//! Database tab: one sub-item per datastore engine of the topology (R11). Elasticsearch embeds
//! the Elasticsearch graph (`es_ui`), the other engines list their datastores. The topology is
//! the Services tab's, read once per document. The chosen sub-item is not stored.

mod access;
#[cfg(test)]
mod access_check;
mod contracts;
mod model;
mod objects;
mod relational;
mod semantic;
#[cfg(test)]
mod view_check;

use std::collections::HashSet;
use std::path::PathBuf;

use slint::ComponentHandle;
use svelo_engine::core::display::one_line;

use crate::context::Loaded;
use crate::tab_support::{self, Actions, Shared, TabState, Topology, index, model as list};
use crate::ui::{AppWindow, DatabaseData, DbEngine, DbModel, DbRel, DbRow};

pub struct DbState {
    root: PathBuf,
    topology: Topology,
    engines: Vec<model::Engine>,
    active: usize,
    /// Tables whose detail is open (`objects::key`).
    open: HashSet<String>,
    /// Lines of the relational list shown; "Show more" adds a page.
    limit: usize,
    /// Why the editor did not open, shown in the tab.
    problem: String,
}

/// Lines per page of the relational list: thousands of columns or objects are not built at once.
const PAGE: usize = 200;

fn build_from(root: PathBuf, topology: Topology) -> DbState {
    let mut engines = (*topology).as_ref().map(model::engines).unwrap_or_default();
    engines.extend((*topology).as_ref().ok().and_then(relational::sub_item));
    DbState {
        root,
        problem: String::new(),
        open: HashSet::new(),
        limit: PAGE,
        topology,
        engines,
        active: 0,
    }
}

pub fn wire(ui: &AppWindow) {
    let a = Actions::<DbState>::new(ui);
    ui.global::<DatabaseData>().on_select(a.on(|s, _, i: i32| {
        s.active = index(i).filter(|i| *i < s.engines.len()).unwrap_or(0);
        s.problem.clear();
        s.limit = PAGE;
    }));
    ui.global::<DatabaseData>()
        .on_toggle(a.on(|s, _, key: slint::SharedString| {
            if !s.open.remove(key.as_str()) {
                s.open.insert(key.to_string());
            }
        }));
    ui.global::<DatabaseData>()
        .on_more(a.on0(|s, _| s.limit += PAGE));
    ui.global::<DatabaseData>()
        .on_open(a.on2(|s, _, file: slint::SharedString, line: i32| {
            s.problem = crate::editor::open(&s.root, &file, line.max(0) as u32)
                .err()
                .unwrap_or_default();
        }));
}

impl DbState {
    fn view(&self) -> DbModel {
        let Ok(t) = &*self.topology else {
            return DbModel {
                state: 2,
                ..Default::default()
            };
        };
        let engine = self.engines.get(self.active);
        let name = engine.map(|e| e.name.as_str());
        let es = name == Some("elasticsearch");
        let rel_mode = engine.is_some_and(|e| e.orphan || model::is_relational(&e.name));
        let is_contracts = name == Some(contracts::SUB_ITEM);
        let is_semantic = name == Some(semantic::SUB_ITEM);
        let relational = rel_mode || is_contracts || is_semantic;
        let rows = match name {
            Some(e) if !es && !relational => model::rows(t, e),
            _ => Vec::new(),
        };
        let mut rel = if is_contracts {
            contracts::lines(t, &self.open)
        } else if is_semantic {
            semantic::lines(t, &self.open)
        } else {
            engine
                .filter(|_| rel_mode)
                .map(|e| relational::lines(t, e, &self.open))
                .unwrap_or_default()
        };
        let more = rel.len().saturating_sub(self.limit);
        rel.truncate(self.limit);
        DbModel {
            state: 1,
            engines: list(self.engines.iter().map(|e| DbEngine {
                name: one_line(&e.name).as_ref().into(),
                count: e.count as i32,
                orphan: e.orphan,
            })),
            active: self.active as i32,
            es,
            relational,
            problem: self.problem.as_str().into(),
            more: more as i32,
            rel: list(rel.iter().map(|l| DbRel {
                kind: l.kind,
                text: one_line(&l.text).as_ref().into(),
                detail: one_line(&l.detail).as_ref().into(),
                file: one_line(&l.file).as_ref().into(),
                open_file: l.file.as_str().into(),
                line: l.line,
                clickable: l.clickable,
                expandable: l.expandable,
                open: l.open,
                key: l.key.as_str().into(),
                flags: l.flags,
            })),
            rows: list(rows.iter().map(|r| DbRow {
                id: one_line(&r.id).as_ref().into(),
                endpoint: one_line(&r.endpoint).as_ref().into(),
                services: one_line(&r.services).as_ref().into(),
                database: one_line(&r.database).as_ref().into(),
            })),
        }
    }
}

impl TabState for DbState {
    fn push(&mut self, ui: &AppWindow) {
        ui.global::<DatabaseData>().set_model(self.view());
    }

    fn pending(ui: &AppWindow, error: Option<&str>) {
        ui.global::<DatabaseData>().set_model(DbModel {
            state: if error.is_some() { 2 } else { 0 },
            ..Default::default()
        });
    }
}

/// Show the active document's tab; the topology is the Services tab's.
pub fn show(ui: &AppWindow, data: &Loaded) {
    tab_support::show_async(ui, || {
        let (root, slot) = (data.root.to_path_buf(), Shared::<Topology>::active());
        let set = crate::documents_set::active_set();
        move || {
            let topology = tab_support::topology(&slot, &root, set.as_deref());
            let mut s = build_from(root, topology);
            snapshot_overrides(&mut s);
            s
        }
    });
}

/// `SVELO_DESKTOP_DB_ENGINE=redis` opens that sub-item, `SVELO_DESKTOP_DB_OPEN=<table>`
/// opens that table's detail (snapshot runs).
#[cfg(feature = "snapshot")]
fn snapshot_overrides(s: &mut DbState) {
    if let Ok(name) = std::env::var("SVELO_DESKTOP_DB_ENGINE")
        && let Some(i) = s.engines.iter().position(|e| e.name == name)
    {
        s.active = i;
    }
    if let (Ok(table), Ok(t)) = (std::env::var("SVELO_DESKTOP_DB_OPEN"), &*s.topology) {
        let keys = t.datastores.tables.iter().filter(|x| x.name == table);
        s.open
            .extend(keys.map(|x| objects::key(&x.service, &x.name)));
    }
}

#[cfg(not(feature = "snapshot"))]
fn snapshot_overrides(_: &mut DbState) {}

#[cfg(test)]
mod tests {
    use slint::Model;

    use svelo_engine::core::{
        Datastore, DatastoreUsage, DbObject, DbObjectKind, Service, ServiceTable, ServiceTopology,
        TableColumn,
    };

    use super::*;

    /// 2 000 columns in one open table and 5 000 views: one page of lines goes to the view.
    #[test]
    fn a_large_relational_list_is_paged() {
        let mut t = ServiceTopology {
            services: vec![Service {
                id: "s".into(),
                name: "s".into(),
                compose_file: "c.yaml".into(),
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
            service: "s".into(),
            datastore: "pg".into(),
            database: None,
            evidence: vec![],
            tables: vec!["wide".into()],
        }];
        let column = |i| TableColumn {
            name: format!("c{i}"),
            data_type: "int".into(),
            nullable: true,
        };
        t.datastores.tables = vec![ServiceTable {
            service: "s".into(),
            name: "wide".into(),
            columns: (0..2000).map(column).collect(),
            ..Default::default()
        }];
        t.datastores.objects = (0..5000)
            .map(|i| DbObject {
                service: "s".into(),
                kind: DbObjectKind::View,
                schema: None,
                name: format!("v{i}"),
                tables: vec![],
                evidence: vec![],
            })
            .collect();
        let mut s = build_from(PathBuf::new(), std::sync::Arc::new(Ok(t)));
        s.open.insert(objects::key("s", "wide"));
        let m = s.view();
        assert_eq!(
            (m.rel.row_count(), m.more),
            (PAGE, (2 + 2000 + 2 + 5000 - PAGE) as i32)
        );
        s.limit += PAGE;
        let m = s.view();
        assert_eq!(m.rel.row_count(), 2 * PAGE);
    }

    /// Names from the repository's SQL stay on one line with a visible escape (R3, E2).
    #[test]
    fn hostile_names_stay_on_one_line() {
        let evidence = vec![svelo_engine::core::ServiceEvidence {
            file: "db/a\nb.sql".into(),
            pointer: String::new(),
            line: Some(1),
            description: String::new(),
        }];
        let mut t = ServiceTopology {
            services: vec![Service {
                id: "s".into(),
                name: "s".into(),
                compose_file: "c.yaml".into(),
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
            service: "s".into(),
            datastore: "pg".into(),
            database: None,
            evidence: vec![],
            tables: vec!["t\u{202e}x".into()],
        }];
        t.datastores.tables = vec![ServiceTable {
            service: "s".into(),
            name: "t\u{202e}x".into(),
            evidence: evidence.clone(),
            ..Default::default()
        }];
        t.datastores.objects = vec![DbObject {
            service: "s".into(),
            kind: DbObjectKind::View,
            schema: None,
            name: "v\nfake_table".into(),
            tables: vec![],
            evidence,
        }];
        let mut s = build_from(PathBuf::new(), std::sync::Arc::new(Ok(t)));
        s.open.insert(objects::key("s", "t\u{202e}x"));
        let m = s.view();
        let all: Vec<String> = m
            .rel
            .iter()
            .flat_map(|r| [r.text, r.detail, r.file])
            .map(|x| x.to_string())
            .collect();
        let bad = |x: &&String| x.contains(['\n', '\u{202e}']);
        assert!(all.iter().any(|x| x.contains("fake_table")), "{all:?}");
        assert_eq!(
            all.iter().filter(bad).collect::<Vec<_>>(),
            Vec::<&String>::new()
        );
        let raw_files: Vec<String> = m
            .rel
            .iter()
            .filter(|r| r.clickable)
            .map(|r| r.open_file.to_string())
            .collect();
        assert!(
            raw_files.iter().any(|f| f.contains('\n')),
            "clickable rows keep the raw open_file path: {raw_files:?}"
        );
    }
}
