//! Shared service-name and table index for service/datastore fitness rules.
//!
//! Built once per `evaluate_service_rules_with` run so every rule recognizes
//! Compose service IDs (`<file>::<name>`), short names after `::`, and
//! explicit `Service.name` values in O(1) per service lookup.

use std::collections::{HashMap, HashSet};

use globset::GlobSet;
use svelo_core::ServiceTopology;

/// Pre-indexed service aliases and table names for one fitness evaluation run.
pub(crate) struct ServiceNameIndex<'a> {
    by_id: HashMap<&'a str, Vec<&'a str>>,
    unique_aliases: Vec<&'a str>,
    unique_tables: Vec<&'a str>,
}

impl<'a> ServiceNameIndex<'a> {
    /// Build a single index of all known service aliases and table names from `topology`.
    pub(crate) fn build(topology: &'a ServiceTopology) -> Self {
        let mut builder = IndexBuilder::default();
        for svc in &topology.services {
            builder.record_service(svc.id.as_str(), Some(svc.name.as_str()));
        }
        builder.index_datastores(topology);
        builder.index_routes_and_deps(topology);
        Self {
            by_id: builder.by_id,
            unique_aliases: builder.unique_aliases,
            unique_tables: builder.unique_tables,
        }
    }

    /// Return true when `service_id` or any of its indexed aliases matches `glob`.
    pub(crate) fn matches_glob(&self, glob: &GlobSet, service_id: &str) -> bool {
        if let Some(aliases) = self.by_id.get(service_id) {
            return aliases.iter().any(|alias| glob.is_match(alias));
        }
        if !service_id.is_empty() && glob.is_match(service_id) {
            return true;
        }
        service_id
            .rsplit_once("::")
            .is_some_and(|(_, short)| !short.is_empty() && glob.is_match(short))
    }

    /// Return true when any service ID in `services` matches `glob` via any alias.
    pub(crate) fn any_in_matches(&self, glob: &GlobSet, services: &[String]) -> bool {
        services
            .iter()
            .any(|svc| self.matches_glob(glob, svc.as_str()))
    }

    /// Return true when at least one known service alias in the topology matches `glob`.
    pub(crate) fn any_service_matches(&self, glob: &GlobSet) -> bool {
        self.unique_aliases.iter().any(|alias| glob.is_match(alias))
    }

    /// Return true when at least one known table in the topology matches `glob`.
    pub(crate) fn any_table_matches(&self, glob: &GlobSet) -> bool {
        self.unique_tables.iter().any(|table| glob.is_match(table))
    }
}

/// True when `pattern` is a bare Compose service ID (`<file>::<service>`)
/// rather than a prefixed selector (`service:`, `path:`, `table:`, etc.).
pub(crate) fn is_bare_compose_id(pattern: &str) -> bool {
    pattern
        .split_once(':')
        .is_some_and(|(before, after)| !before.is_empty() && after.starts_with(':'))
}

#[derive(Default)]
struct IndexBuilder<'a> {
    by_id: HashMap<&'a str, Vec<&'a str>>,
    seen_aliases: HashSet<&'a str>,
    unique_aliases: Vec<&'a str>,
    seen_tables: HashSet<&'a str>,
    unique_tables: Vec<&'a str>,
}

impl<'a> IndexBuilder<'a> {
    fn index_datastores(&mut self, topology: &'a ServiceTopology) {
        for shared in &topology.datastores.shared {
            for svc in &shared.services {
                self.record_service(svc.as_str(), None);
            }
            for writer in &shared.writers {
                for svc in &writer.services {
                    self.record_service(svc.as_str(), None);
                }
            }
            for table in &shared.tables {
                self.record_table(table.as_str());
            }
        }
        for tbl in &topology.datastores.tables {
            self.record_service(tbl.service.as_str(), None);
            self.record_table(tbl.name.as_str());
        }
        for access in &topology.datastores.accesses {
            self.record_service(access.service.as_str(), None);
            self.record_table(access.table.as_str());
        }
    }

    fn index_routes_and_deps(&mut self, topology: &'a ServiceTopology) {
        for sc in &topology.self_calls {
            self.record_service(sc.service.as_str(), None);
        }
        for dep in &topology.dependencies {
            if !dep.from.starts_with("shared-lib:") {
                self.record_service(dep.from.as_str(), None);
            }
            self.record_service(dep.to.as_str(), None);
        }
        for route in &topology.routes {
            self.record_service(route.service.as_str(), None);
            for step in &route.steps {
                if !step.to.starts_with("shared-lib:") {
                    self.record_service(step.to.as_str(), None);
                }
            }
        }
    }

    fn record_service(&mut self, id: &'a str, explicit_name: Option<&'a str>) {
        if id.is_empty() {
            return;
        }
        let names = self.by_id.entry(id).or_default();
        push_service_aliases(names, id, explicit_name);
        for &alias in names.iter() {
            if self.seen_aliases.insert(alias) {
                self.unique_aliases.push(alias);
            }
        }
    }

    fn record_table(&mut self, table: &'a str) {
        if !table.is_empty() && self.seen_tables.insert(table) {
            self.unique_tables.push(table);
        }
    }
}

fn push_service_aliases<'a>(out: &mut Vec<&'a str>, id: &'a str, explicit_name: Option<&'a str>) {
    if !out.contains(&id) {
        out.push(id);
    }
    if let Some((_, short)) = id.rsplit_once("::")
        && !short.is_empty()
        && !out.contains(&short)
    {
        out.push(short);
    }
    if let Some(name) = explicit_name
        && !name.is_empty()
        && !out.contains(&name)
    {
        out.push(name);
    }
}
