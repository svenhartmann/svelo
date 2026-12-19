//! Table details (schema, columns, foreign keys) and the SQL objects of a datastore, as view lines.

use std::collections::HashSet;

use svelo_engine::core::{DbObject, DbObjectKind, ServiceTopology, relational_usages};

/// A table with its evidence; a file carrying a `<project>:` prefix is not clickable.
#[derive(Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub file: String,
    pub line: u32,
    pub clickable: bool,
}

/// One display line of the sub-item, flat for the view.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    /// 0 datastore, 1 service, 2 table, 3 shared table, 4 shared database, 5 shared server,
    /// 6 schema, 7 column (detail: type), 8 foreign key, 9 object group (text: kind, flags: count),
    /// 10 object (detail: its tables).
    pub kind: i32,
    pub text: String,
    pub detail: String,
    pub file: String,
    pub line: i32,
    pub clickable: bool,
    /// Table: has a detail to open; `open` says it is; `key` names it for the toggle.
    pub expandable: bool,
    pub open: bool,
    pub key: String,
    /// Column: bit 0 primary key, bit 1 nullable.
    pub flags: i32,
}

pub fn line(kind: i32, text: &str, detail: &str) -> Line {
    Line {
        kind,
        text: text.into(),
        detail: detail.into(),
        file: String::new(),
        line: 0,
        clickable: false,
        expandable: false,
        open: false,
        key: String::new(),
        flags: 0,
    }
}

/// The toggle key of a table: its service and name.
pub fn key(service: &str, name: &str) -> String {
    format!("{service}\u{1}{name}")
}

/// The line of `table` and, when it has columns or keys, its detail (only if it is open).
pub fn table_rows(
    t: &ServiceTopology,
    service: &str,
    table: &Table,
    open: &HashSet<String>,
    out: &mut Vec<Line>,
) {
    let st = t
        .datastores
        .tables
        .iter()
        .find(|x| x.service == service && x.name == table.name);
    let expandable = st.is_some_and(|x| !x.columns.is_empty() || !x.foreign_keys.is_empty());
    let key = key(service, &table.name);
    let open = expandable && open.contains(&key);
    out.push(Line {
        file: table.file.clone(),
        line: table.line as i32,
        clickable: table.clickable,
        expandable,
        open,
        key,
        ..line(2, &table.name, "")
    });
    let Some(st) = st.filter(|_| open) else {
        return;
    };
    if let Some(schema) = &st.schema {
        out.push(line(6, schema, ""));
    }
    for c in &st.columns {
        let pk = st
            .primary_key
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&c.name));
        out.push(Line {
            flags: i32::from(pk) | (i32::from(c.nullable) << 1),
            key: format!("{}.{}", table.name, c.name),
            ..line(7, &c.name, &c.data_type)
        });
    }
    for fk in &st.foreign_keys {
        let schema = fk
            .referred_schema
            .as_ref()
            .map_or(String::new(), |s| format!("{s}."));
        let refs = match fk.referred_columns.is_empty() {
            true => String::new(),
            false => format!("({})", fk.referred_columns.join(", ")),
        };
        let text = format!(
            "{} → {schema}{}{refs}",
            fk.columns.join(", "),
            fk.referred_table
        );
        out.push(line(8, &text, ""));
    }
}

const KINDS: [(DbObjectKind, &str); 5] = [
    (DbObjectKind::View, "view"),
    (DbObjectKind::Index, "index"),
    (DbObjectKind::Procedure, "procedure"),
    (DbObjectKind::Function, "function"),
    (DbObjectKind::Trigger, "trigger"),
];

/// Of `services`, those with exactly one relational usage (the rule of `svelo services`,
/// `relational_usages`): their objects and accesses stand under that datastore.
pub fn single_store<'a>(t: &ServiceTopology, services: &[&'a str]) -> Vec<&'a str> {
    let usages = relational_usages(&t.datastores);
    let one = |s: &&str| usages.get(s).is_some_and(|u| u.len() == 1);
    services.iter().copied().filter(one).collect()
}

/// Services with objects or accesses and no single relational usage: they stand once in the
/// sub-item "tables without datastore".
pub fn orphan_services(t: &ServiceTopology) -> Vec<&str> {
    let usages = relational_usages(&t.datastores);
    let d = &t.datastores;
    let mut out: Vec<&str> = Vec::new();
    for s in (d.objects.iter().map(|o| o.service.as_str()))
        .chain(d.accesses.iter().map(|a| a.service.as_str()))
    {
        if !out.contains(&s) && usages.get(s).is_none_or(|u| u.len() != 1) {
            out.push(s);
        }
    }
    out
}

/// The objects of `services` grouped by kind; empty groups are left out.
pub fn object_rows(t: &ServiceTopology, services: &[&str], out: &mut Vec<Line>) {
    for (kind, label) in KINDS {
        let mut objects: Vec<&DbObject> = t
            .datastores
            .objects
            .iter()
            .filter(|o| o.kind == kind && services.contains(&o.service.as_str()))
            .collect();
        objects.sort_by(|a, b| (&a.schema, &a.name).cmp(&(&b.schema, &b.name)));
        if objects.is_empty() {
            continue;
        }
        out.push(Line {
            flags: objects.len() as i32,
            ..line(9, label, "")
        });
        out.extend(objects.iter().map(|o| {
            let e = o.evidence.first();
            let file = e.map(|e| e.file.clone()).unwrap_or_default();
            let name = match &o.schema {
                Some(s) => format!("{s}.{}", o.name),
                None => o.name.clone(),
            };
            Line {
                clickable: !file.is_empty() && !file.contains(':'),
                line: e.and_then(|e| e.line).unwrap_or(0) as i32,
                file,
                ..line(10, &name, &o.tables.join(", "))
            }
        }));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use svelo_engine::core::{
        Datastore, DatastoreUsage, DbObject, DbObjectKind, Service, ServiceEvidence, ServiceTable,
        TableColumn, TableForeignKey,
    };

    use super::*;

    pub(crate) const SVC: &str = "c::orders";

    fn col(name: &str, ty: &str, nullable: bool) -> TableColumn {
        TableColumn {
            name: name.into(),
            data_type: ty.into(),
            nullable,
        }
    }

    fn object(kind: DbObjectKind, name: &str, tables: &[&str]) -> DbObject {
        DbObject {
            service: SVC.into(),
            kind,
            schema: None,
            name: name.into(),
            tables: tables.iter().map(|t| t.to_string()).collect(),
            evidence: vec![ServiceEvidence {
                file: "db/schema.sql".into(),
                pointer: String::new(),
                line: Some(12),
                description: String::new(),
            }],
        }
    }

    pub(crate) fn topology() -> ServiceTopology {
        let mut t = ServiceTopology {
            services: vec![Service {
                id: SVC.into(),
                name: "orders".into(),
                compose_file: "compose.yaml".into(),
                build_context: None,
                networks: vec![],
                profiles: vec![],
                project: None,
            }],
            ..Default::default()
        };
        t.datastores.nodes = vec![Datastore {
            id: "pg".into(),
            engine: Some("postgresql".into()),
            service: None,
            host: None,
            port: None,
            evidence: vec![],
        }];
        t.datastores.usages = vec![DatastoreUsage {
            service: SVC.into(),
            datastore: "pg".into(),
            database: None,
            evidence: vec![],
            tables: vec!["orders".into(), "plain".into()],
        }];
        t.datastores.tables = vec![
            ServiceTable {
                service: SVC.into(),
                name: "orders".into(),
                schema: Some("shop".into()),
                columns: vec![col("id", "bigint", false), col("note", "text", true)],
                primary_key: vec!["id".into()],
                foreign_keys: vec![TableForeignKey {
                    columns: vec!["customer_id".into()],
                    referred_schema: Some("shop".into()),
                    referred_table: "customers".into(),
                    referred_columns: vec!["id".into()],
                }],
                evidence: vec![],
            },
            ServiceTable {
                service: SVC.into(),
                name: "plain".into(),
                ..Default::default()
            },
        ];
        t.datastores.objects = vec![
            object(DbObjectKind::Index, "ix_b", &["orders"]),
            object(DbObjectKind::View, "v_a", &["orders"]),
            object(DbObjectKind::Trigger, "tr", &["orders"]),
            object(DbObjectKind::Index, "ix_c", &["orders"]),
        ];
        t
    }

    fn table(name: &str) -> Table {
        Table {
            name: name.into(),
            file: "db/schema.sql".into(),
            line: 3,
            clickable: true,
        }
    }

    fn rows(t: &ServiceTopology, name: &str, open: bool) -> Vec<Line> {
        let set: HashSet<String> = open.then(|| key(SVC, name)).into_iter().collect();
        let mut out = Vec::new();
        table_rows(t, SVC, &table(name), &set, &mut out);
        out
    }

    pub(crate) fn kinds(l: &[Line]) -> Vec<i32> {
        l.iter().map(|l| l.kind).collect()
    }

    #[test]
    fn an_open_table_lists_schema_columns_with_marks_and_foreign_keys() {
        let l = rows(&topology(), "orders", true);
        assert_eq!(kinds(&l), [2, 6, 7, 7, 8]);
        assert!(l[0].expandable && l[0].open);
        assert_eq!(l[0].key, key(SVC, "orders"));
        assert_eq!(l[1].text, "shop");
        assert_eq!(
            (l[2].text.as_str(), l[2].detail.as_str(), l[2].flags),
            ("id", "bigint", 1)
        );
        assert_eq!(
            (l[3].text.as_str(), l[3].detail.as_str(), l[3].flags),
            ("note", "text", 2)
        );
        assert_eq!(l[4].text, "customer_id → shop.customers(id)");
    }

    #[test]
    fn a_closed_table_is_one_expandable_line_with_its_evidence() {
        let l = rows(&topology(), "orders", false);
        assert_eq!(kinds(&l), [2]);
        assert!(l[0].expandable && !l[0].open);
        assert_eq!(
            (l[0].file.as_str(), l[0].line, l[0].clickable),
            ("db/schema.sql", 3, true)
        );
    }

    #[test]
    fn a_table_without_columns_stays_as_before() {
        for open in [false, true] {
            let l = rows(&topology(), "plain", open);
            assert_eq!(kinds(&l), [2]);
            assert!(!l[0].expandable && !l[0].open);
        }
    }

    #[test]
    fn objects_are_grouped_by_kind_with_counts_and_empty_groups_are_absent() {
        let mut out = Vec::new();
        object_rows(&topology(), &[SVC], &mut out);
        assert_eq!(kinds(&out), [9, 10, 9, 10, 10, 9, 10]);
        let heads: Vec<_> = out
            .iter()
            .filter(|l| l.kind == 9)
            .map(|l| (l.text.as_str(), l.flags))
            .collect();
        assert_eq!(heads, [("view", 1), ("index", 2), ("trigger", 1)]);
        assert_eq!(out[1].text, "v_a");
        assert_eq!(out[1].detail, "orders");
        assert_eq!(
            (out[1].file.as_str(), out[1].line, out[1].clickable),
            ("db/schema.sql", 12, true)
        );
        let mut none = Vec::new();
        object_rows(&topology(), &["c::other"], &mut none);
        assert!(none.is_empty());
    }
}
