//! Target resolution, strict disambiguation and Git-diff seed extraction (ADR 0028).
use crate::api_contracts::ApiContractReport;
use crate::change_context::DiffSelection;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::CanonicalPath;
use svelo_core::domain_model::DomainModel;
use svelo_core::{
    ANY_METHOD, CallAnalysis, Graph, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNodeKind,
    ImpactQueryDirection, ImpactTarget, MAX_EXPLICIT_TARGETS, MAX_IMPACT_DEPTH, MAX_IMPACT_EDGES,
    MAX_IMPACT_NODES, NodeId, NodeKind, ServiceTopology, SveloError, UiFlow,
    normalize_path_pattern,
};
use svelo_services::GraphqlReport;

/// Query options validated before running impact analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactOptions {
    pub targets: Vec<String>,
    pub base: Option<String>,
    pub direction: ImpactQueryDirection,
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_edges: usize,
    pub layers: Vec<ImpactLayer>,
}

impl Default for ImpactOptions {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            base: None,
            direction: ImpactQueryDirection::Downstream,
            max_depth: svelo_core::DEFAULT_IMPACT_DEPTH,
            max_nodes: svelo_core::DEFAULT_IMPACT_NODES,
            max_edges: svelo_core::DEFAULT_IMPACT_EDGES,
            layers: Vec::new(),
        }
    }
}

impl ImpactOptions {
    /// Validates explicit targets, depth, node/edge budgets and optional Git ref.
    pub fn validate(&self) -> Result<Vec<ImpactTarget>, SveloError> {
        if self.targets.is_empty() && self.base.is_none() {
            return Err(SveloError::Analysis(
                "supply at least one target or a --base Git ref".into(),
            ));
        }
        if self.targets.len() > MAX_EXPLICIT_TARGETS {
            return Err(SveloError::Analysis(format!(
                "at most {MAX_EXPLICIT_TARGETS} explicit targets are allowed (got {})",
                self.targets.len()
            )));
        }
        if self.max_depth > MAX_IMPACT_DEPTH {
            return Err(SveloError::Analysis(format!(
                "depth must be 0..={MAX_IMPACT_DEPTH} (got {})",
                self.max_depth
            )));
        }
        if self.max_nodes == 0 || self.max_nodes > MAX_IMPACT_NODES {
            return Err(SveloError::Analysis(format!(
                "max_nodes must be 1..={MAX_IMPACT_NODES} (got {})",
                self.max_nodes
            )));
        }
        if self.max_edges == 0 || self.max_edges > MAX_IMPACT_EDGES {
            return Err(SveloError::Analysis(format!(
                "max_edges must be 1..={MAX_IMPACT_EDGES} (got {})",
                self.max_edges
            )));
        }
        if let Some(base) = &self.base
            && (base.trim().is_empty()
                || base.len() > svelo_core::MAX_TARGET_BYTES
                || base.contains('\0'))
        {
            return Err(SveloError::Analysis(
                "Git base ref must be 1..=1024 UTF-8 bytes without NUL".into(),
            ));
        }
        self.targets
            .iter()
            .map(|raw| ImpactTarget::parse(raw))
            .collect()
    }
}

/// Borrowed static models used to resolve target selectors without guessing.
#[derive(Debug, Default)]
pub struct TargetUniverse<'a> {
    pub graph: Option<&'a Graph>,
    pub calls: Option<&'a CallAnalysis>,
    pub services: Option<&'a ServiceTopology>,
    pub domain: Option<&'a DomainModel>,
    pub ui_flow: Option<&'a UiFlow>,
    pub contracts: Option<&'a ApiContractReport>,
    pub graphql: Option<&'a GraphqlReport>,
    /// Optional physical repo-relative path -> concrete graph node IDs.
    pub source_nodes: Option<&'a BTreeMap<String, Vec<NodeId>>>,
}

/// One uniquely resolved canonical seed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResolvedSeed {
    pub id: String,
    pub kind: ImpactNodeKind,
    pub label: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// Result of resolving all explicit targets and optional Git-diff seeds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedResolution {
    pub seeds: Vec<ResolvedSeed>,
    pub gaps: Vec<ImpactGap>,
    pub base_commit: Option<String>,
}

/// Resolves all explicit targets strictly; fails on unresolved or ambiguous targets.
pub fn resolve_targets(
    universe: &TargetUniverse<'_>,
    targets: &[ImpactTarget],
) -> Result<Vec<ResolvedSeed>, SveloError> {
    let mut seeds = BTreeSet::new();
    for target in targets {
        seeds.insert(universe.resolve_one(target)?);
    }
    Ok(seeds.into_iter().collect())
}

/// Resolves changed files from a read-only Git diff (`--base <git-ref>`).
/// Deleted, unmapped or ambiguous files become `unresolved_target` gaps instead
/// of aborting the whole analysis.
pub fn resolve_git_diff_seeds(
    root: &Path,
    base: &str,
    universe: &TargetUniverse<'_>,
) -> Result<SeedResolution, SveloError> {
    let root = root.canonical()?;
    let diff = crate::change_context::changed_files(&root, base)?;
    Ok(resolve_diff_selection(&diff, universe))
}

/// Pure seed resolver for a pre-fetched [`DiffSelection`].
pub(crate) fn resolve_diff_selection(
    diff: &DiffSelection,
    universe: &TargetUniverse<'_>,
) -> SeedResolution {
    let mut out = SeedResolution {
        seeds: Vec::new(),
        gaps: Vec::new(),
        base_commit: Some(diff.commit.clone()),
    };
    let physical = physical_source_counts(universe.source_nodes);
    let mut unique = BTreeSet::new();
    for (file, status) in &diff.files {
        if status == "D" {
            out.gaps.push(unresolved_diff_gap(
                file,
                "deleted in working tree; former callers are not reconstructed",
            ));
            continue;
        }
        match universe.resolve_diff_file(&physical, file) {
            Ok(seed) => {
                unique.insert(seed);
            }
            Err(reason) => out.gaps.push(unresolved_diff_gap(file, &reason)),
        }
    }
    out.seeds = unique.into_iter().collect();
    out
}

pub(crate) fn canonical_table_key(schema: Option<&str>, table: &str) -> String {
    let t = table.trim().to_ascii_lowercase();
    match schema.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("{}.{t}", s.to_ascii_lowercase()),
        None => t,
    }
}

pub(crate) fn canonical_endpoint_id(method: &str, path: &str) -> String {
    let norm_method = method.trim().to_ascii_uppercase();
    let norm_path = normalize_path_pattern(path.split('?').next().unwrap_or(path));
    format!("endpoint:{norm_method} {norm_path}")
}

fn physical_source_counts(
    source_nodes: Option<&BTreeMap<String, Vec<NodeId>>>,
) -> BTreeMap<NodeId, usize> {
    let mut counts = BTreeMap::new();
    for ids in source_nodes.into_iter().flat_map(|m| m.values()) {
        for id in ids {
            *counts.entry(*id).or_default() += 1;
        }
    }
    counts
}

fn unresolved_diff_gap(file: &str, reason: &str) -> ImpactGap {
    ImpactGap {
        kind: ImpactGapKind::UnresolvedTarget,
        node_id: Some(format!("file:{file}")),
        layer: Some(ImpactLayer::Code),
        file: Some(file.to_string()),
        line: None,
        message: format!("diff seed `{file}` skipped: {reason}"),
        project: None,
    }
}

fn table_matches(
    req_schema: Option<&str>,
    req_name: &str,
    cand_schema: Option<&str>,
    cand_name: &str,
) -> bool {
    if !cand_name.eq_ignore_ascii_case(req_name) {
        return false;
    }
    match req_schema {
        Some(s) => cand_schema.is_some_and(|cs| cs.eq_ignore_ascii_case(s)),
        None => true,
    }
}

fn pick_unique(
    selector: &str,
    candidates: BTreeSet<ResolvedSeed>,
) -> Result<ResolvedSeed, SveloError> {
    match candidates.len() {
        0 => Err(SveloError::Analysis(format!(
            "unresolved impact target `{selector}`: no matching artifact found"
        ))),
        1 => Ok(candidates.into_iter().next().unwrap()),
        _ => {
            let list: Vec<&str> = candidates.iter().map(|c| c.id.as_str()).collect();
            Err(SveloError::Analysis(format!(
                "ambiguous impact target `{selector}` matches {} candidates: {}",
                list.len(),
                list.join(", ")
            )))
        }
    }
}

fn insert_seed(
    found: &mut BTreeMap<String, ResolvedSeed>,
    id: String,
    kind: ImpactNodeKind,
    label: String,
    file: Option<String>,
    line: Option<u32>,
) {
    found.entry(id.clone()).or_insert(ResolvedSeed {
        id,
        kind,
        label,
        file,
        line,
    });
}

fn endpoint_method_matches(req: Option<&str>, cand: &str) -> bool {
    match req {
        None => true,
        Some(m) => cand.eq_ignore_ascii_case(m) || cand == ANY_METHOD,
    }
}

impl TargetUniverse<'_> {
    fn resolve_one(&self, target: &ImpactTarget) -> Result<ResolvedSeed, SveloError> {
        let candidates = match target {
            ImpactTarget::Table { schema, name } => self.match_tables(schema.as_deref(), name),
            ImpactTarget::Column {
                schema,
                table,
                column,
            } => self.match_columns(schema.as_deref(), table, column),
            ImpactTarget::File(path) => self.match_files(path),
            ImpactTarget::Symbol(sym) => self.match_symbols(sym),
            ImpactTarget::Service(svc) => self.match_services(svc),
            ImpactTarget::Endpoint { method, path } => {
                self.match_endpoints(method.as_deref(), path)
            }
            ImpactTarget::Event(ev) => self.match_events(ev),
            ImpactTarget::Screen(scr) => self.match_screens(scr),
            ImpactTarget::Contract(c) => self.match_contracts(c),
            ImpactTarget::Unprefixed(raw) => self.resolve_unprefixed(raw),
        };
        pick_unique(&target.canonical_id(), candidates)
    }

    fn resolve_diff_file(
        &self,
        physical_per_node: &BTreeMap<NodeId, usize>,
        file: &str,
    ) -> Result<ResolvedSeed, String> {
        if let Some(map) = self.source_nodes {
            return match map.get(file).map(Vec::as_slice) {
                None => Err("not in analysis".into()),
                Some([]) => Err("unmapped source".into()),
                Some([id]) if physical_per_node.get(id) == Some(&1) => Ok(ResolvedSeed {
                    id: format!("file:{file}"),
                    kind: ImpactNodeKind::File,
                    label: file.to_string(),
                    file: Some(file.to_string()),
                    line: None,
                }),
                Some(_) => Err("ambiguous source node".into()),
            };
        }
        let matches = self.match_files(file);
        match matches.len() {
            1 => Ok(matches.into_iter().next().unwrap()),
            0 => Err("not in analysis".into()),
            _ => Err("ambiguous source node".into()),
        }
    }

    fn resolve_unprefixed(&self, raw: &str) -> BTreeSet<ResolvedSeed> {
        let file_hits = self.match_files(raw);
        if file_hits.len() == 1 {
            return file_hits;
        }
        let mut all = file_hits;
        if let Ok(ImpactTarget::Table { schema, name }) =
            ImpactTarget::parse(&format!("table:{raw}"))
        {
            all.extend(self.match_tables(schema.as_deref(), &name));
        }
        if let Ok(ImpactTarget::Column {
            schema,
            table,
            column,
        }) = ImpactTarget::parse(&format!("column:{raw}"))
        {
            all.extend(self.match_columns(schema.as_deref(), &table, &column));
        }
        all.extend(self.match_symbols(raw));
        all.extend(self.match_services(raw));
        if let Ok(ImpactTarget::Endpoint { method, path }) =
            ImpactTarget::parse(&format!("endpoint:{raw}"))
        {
            all.extend(self.match_endpoints(method.as_deref(), &path));
        }
        all.extend(self.match_events(raw));
        all.extend(self.match_screens(raw));
        all.extend(self.match_contracts(raw));
        all
    }

    fn match_tables(&self, schema: Option<&str>, name: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeMap::new();
        let Some(topo) = self.services else {
            return BTreeSet::new();
        };
        let mut record = |s: Option<&str>, n: &str, file: Option<String>, line: Option<u32>| {
            if table_matches(schema, name, s, n) {
                let key = canonical_table_key(s, n);
                insert_seed(
                    &mut found,
                    format!("table:{key}"),
                    ImpactNodeKind::Table,
                    key,
                    file,
                    line,
                );
            }
        };
        for t in &topo.datastores.tables {
            let ev = t.evidence.first();
            record(
                t.schema.as_deref(),
                &t.name,
                ev.map(|e| e.file.clone()),
                ev.and_then(|e| e.line),
            );
        }
        for a in &topo.datastores.accesses {
            let ev = a.evidence.first();
            record(
                a.schema.as_deref(),
                &a.table,
                ev.map(|e| e.file.clone()),
                ev.and_then(|e| e.line),
            );
        }
        for tbl in topo.datastores.shared.iter().flat_map(|s| &s.tables) {
            record(None, tbl, None, None);
        }
        for c in &topo.data_contracts.contracts {
            for obj in &c.objects {
                let tname = obj.physical_name.as_deref().unwrap_or(&obj.name);
                record(
                    obj.schema.as_deref(),
                    tname,
                    Some(c.file.clone()),
                    u32::try_from(obj.line).ok(),
                );
            }
        }
        for m in &topo.semantic_models.models {
            for ds in &m.datasets {
                record(
                    ds.schema.as_deref(),
                    &ds.table,
                    Some(m.file.clone()),
                    u32::try_from(ds.line).ok(),
                );
            }
        }
        found.into_values().collect()
    }

    fn match_columns(
        &self,
        schema: Option<&str>,
        table: &str,
        column: &str,
    ) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeMap::new();
        let Some(topo) = self.services else {
            return BTreeSet::new();
        };
        self.match_ddl_columns(topo, schema, table, column, &mut found);
        self.match_odcs_and_semantic_columns(topo, schema, table, column, &mut found);
        found.into_values().collect()
    }

    fn match_ddl_columns(
        &self,
        topo: &ServiceTopology,
        schema: Option<&str>,
        table: &str,
        column: &str,
        found: &mut BTreeMap<String, ResolvedSeed>,
    ) {
        for t in &topo.datastores.tables {
            let ev = t.evidence.first();
            let file = ev.map(|e| e.file.clone());
            let line = ev.and_then(|e| e.line);
            if table_matches(schema, table, t.schema.as_deref(), &t.name) {
                for col in t
                    .columns
                    .iter()
                    .filter(|c| c.name.eq_ignore_ascii_case(column))
                {
                    let ckey = format!(
                        "{}.{}",
                        canonical_table_key(t.schema.as_deref(), &t.name),
                        col.name.to_ascii_lowercase()
                    );
                    insert_seed(
                        found,
                        format!("column:{ckey}"),
                        ImpactNodeKind::Column,
                        ckey,
                        file.clone(),
                        line,
                    );
                }
            }
            for fk in t.foreign_keys.iter().filter(|fk| {
                table_matches(
                    schema,
                    table,
                    fk.referred_schema.as_deref(),
                    &fk.referred_table,
                ) && fk
                    .referred_columns
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(column))
            }) {
                let ckey = format!(
                    "{}.{}",
                    canonical_table_key(fk.referred_schema.as_deref(), &fk.referred_table),
                    column.to_ascii_lowercase()
                );
                insert_seed(
                    found,
                    format!("column:{ckey}"),
                    ImpactNodeKind::Column,
                    ckey,
                    file.clone(),
                    line,
                );
            }
        }
    }

    fn match_odcs_and_semantic_columns(
        &self,
        topo: &ServiceTopology,
        schema: Option<&str>,
        table: &str,
        column: &str,
        found: &mut BTreeMap<String, ResolvedSeed>,
    ) {
        for c in &topo.data_contracts.contracts {
            for obj in &c.objects {
                let tname = obj.physical_name.as_deref().unwrap_or(&obj.name);
                if !table_matches(schema, table, obj.schema.as_deref(), tname) {
                    continue;
                }
                for prop in obj
                    .properties
                    .iter()
                    .filter(|p| p.name.eq_ignore_ascii_case(column))
                {
                    let ckey = format!(
                        "{}.{}",
                        canonical_table_key(obj.schema.as_deref(), tname),
                        prop.name.to_ascii_lowercase()
                    );
                    insert_seed(
                        found,
                        format!("column:{ckey}"),
                        ImpactNodeKind::Column,
                        ckey,
                        Some(c.file.clone()),
                        u32::try_from(prop.line).ok(),
                    );
                }
            }
        }
        for m in &topo.semantic_models.models {
            for ds in m
                .datasets
                .iter()
                .filter(|d| table_matches(schema, table, d.schema.as_deref(), &d.table))
            {
                for field in ds
                    .fields
                    .iter()
                    .filter(|f| f.name.eq_ignore_ascii_case(column))
                {
                    let ckey = format!(
                        "{}.{}",
                        canonical_table_key(ds.schema.as_deref(), &ds.table),
                        field.name.to_ascii_lowercase()
                    );
                    insert_seed(
                        found,
                        format!("column:{ckey}"),
                        ImpactNodeKind::Column,
                        ckey,
                        Some(m.file.clone()),
                        u32::try_from(field.line).ok(),
                    );
                }
            }
        }
    }

    fn match_files(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeSet::new();
        if let Some(ids) = self.source_nodes.and_then(|m| m.get(selector))
            && ids.len() == 1
        {
            found.insert(ResolvedSeed {
                id: format!("file:{selector}"),
                kind: ImpactNodeKind::File,
                label: selector.to_string(),
                file: Some(selector.to_string()),
                line: None,
            });
            return found;
        }
        let Some(graph) = self.graph else {
            return found;
        };
        let concrete: Vec<&str> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File && !n.name.ends_with("/*"))
            .map(|n| n.name.as_str())
            .collect();
        let hit = concrete
            .iter()
            .copied()
            .find(|&n| n == selector)
            .or_else(|| {
                selector
                    .strip_prefix("src/")
                    .and_then(|s| concrete.iter().copied().find(|&n| n == s))
            });
        if let Some(name) = hit {
            found.insert(ResolvedSeed {
                id: format!("file:{name}"),
                kind: ImpactNodeKind::File,
                label: name.to_string(),
                file: Some(name.to_string()),
                line: None,
            });
        }
        found
    }

    fn match_symbols(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut exact = BTreeSet::new();
        let mut short = BTreeSet::new();
        if let Some(calls) = self.calls {
            collect_call_symbols(calls, selector, &mut exact, &mut short);
        }
        if let Some(domain) = self.domain {
            collect_domain_symbols(domain, selector, &mut exact, &mut short);
        }
        if !exact.is_empty() { exact } else { short }
    }

    fn match_services(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut exact = BTreeSet::new();
        let mut by_name = BTreeSet::new();
        for svc in self.services.into_iter().flat_map(|t| &t.services) {
            let seed = ResolvedSeed {
                id: format!("service:{}", svc.id),
                kind: ImpactNodeKind::Service,
                label: svc.name.clone(),
                file: (!svc.compose_file.is_empty()).then(|| svc.compose_file.clone()),
                line: None,
            };
            if svc.id == selector {
                exact.insert(seed);
            } else if svc.name == selector {
                by_name.insert(seed);
            }
        }
        if !exact.is_empty() { exact } else { by_name }
    }

    fn match_endpoints(&self, method: Option<&str>, norm_path: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeMap::new();
        let mut record = |m: &str, p: &str, file: Option<String>, line: Option<u32>| {
            let cand_path = normalize_path_pattern(p);
            if cand_path == norm_path && endpoint_method_matches(method, m) {
                let id = canonical_endpoint_id(m, p);
                let label = format!("{} {cand_path}", m.to_ascii_uppercase());
                insert_seed(&mut found, id, ImpactNodeKind::Endpoint, label, file, line);
            }
        };
        for r in self.services.into_iter().flat_map(|t| &t.routes) {
            record(&r.method, &r.path, Some(r.file.clone()), Some(r.line));
        }
        for ep in self.ui_flow.into_iter().flat_map(|f| &f.endpoints) {
            record(&ep.method, &ep.path, Some(ep.file.clone()), Some(ep.line));
        }
        for c in self.contracts.into_iter().flat_map(|r| &r.contracts) {
            for (op_m, op_p) in c.operations.iter().filter_map(|o| o.id.split_once(' ')) {
                record(op_m, op_p, Some(c.source_path.clone()), None);
            }
        }
        found.into_values().collect()
    }

    fn match_events(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeMap::new();
        let Some(domain) = self.domain else {
            return BTreeSet::new();
        };
        for ev in domain.events.iter().filter(|e| e.type_name == selector) {
            insert_seed(
                &mut found,
                format!("event:{}", ev.type_name),
                ImpactNodeKind::Event,
                ev.type_name.clone(),
                None,
                None,
            );
        }
        for ie in domain
            .integration_events
            .iter()
            .filter(|e| e.type_name == selector)
        {
            let p = ie.published_by.first();
            insert_seed(
                &mut found,
                format!("event:{}", ie.type_name),
                ImpactNodeKind::Event,
                ie.type_name.clone(),
                p.map(|x| x.file.clone()),
                p.map(|x| x.line),
            );
        }
        for mh in domain
            .message_handlers
            .iter()
            .filter(|h| h.message == selector)
        {
            insert_seed(
                &mut found,
                format!("event:{}", mh.message),
                ImpactNodeKind::Event,
                mh.message.clone(),
                Some(mh.file.clone()),
                Some(mh.line),
            );
        }
        found.into_values().collect()
    }

    fn match_screens(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeSet::new();
        let norm = selector
            .starts_with('/')
            .then(|| normalize_path_pattern(selector));
        for scr in self.ui_flow.into_iter().flat_map(|f| &f.screens) {
            let route_matches = norm.as_deref().is_some_and(|ns| {
                scr.route
                    .as_deref()
                    .is_some_and(|r| normalize_path_pattern(r) == ns)
            });
            if scr.id == selector || scr.name == selector || route_matches {
                found.insert(ResolvedSeed {
                    id: format!("screen:{}", scr.id),
                    kind: ImpactNodeKind::Screen,
                    label: scr.name.clone(),
                    file: Some(scr.file.clone()),
                    line: Some(scr.line),
                });
            }
        }
        found
    }

    fn match_contracts(&self, selector: &str) -> BTreeSet<ResolvedSeed> {
        let mut found = BTreeMap::new();
        if let Some(topo) = self.services {
            collect_data_contracts(topo, selector, &mut found);
        }
        if let Some(api) = self.contracts {
            collect_api_contracts(api, selector, &mut found);
        }
        let gql = self
            .graphql
            .or_else(|| self.contracts.and_then(|c| c.graphql.as_ref()));
        if let Some(gql) = gql {
            collect_graphql_contracts(gql, selector, &mut found);
        }
        found.into_values().collect()
    }
}

fn collect_call_symbols(
    calls: &CallAnalysis,
    selector: &str,
    exact: &mut BTreeSet<ResolvedSeed>,
    short: &mut BTreeSet<ResolvedSeed>,
) {
    let class_names: BTreeMap<&str, &str> = calls
        .classes
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    for cls in &calls.classes {
        let qualified = if cls.package.is_empty() {
            cls.name.clone()
        } else {
            format!("{}.{}", cls.package, cls.name)
        };
        let seed = ResolvedSeed {
            id: format!("symbol:{}", cls.id),
            kind: ImpactNodeKind::Symbol,
            label: qualified.clone(),
            file: Some(cls.file.clone()),
            line: Some(cls.line),
        };
        if cls.id == selector || qualified == selector {
            exact.insert(seed);
        } else if cls.name == selector {
            short.insert(seed);
        }
    }
    for m in &calls.methods {
        let cname = class_names.get(m.class_id.as_str()).copied().unwrap_or("");
        let pair = format!("{cname}.{}", m.name);
        let full = format!("{}.{}", m.class_id, m.name);
        let seed = ResolvedSeed {
            id: format!("symbol:{}", m.id),
            kind: ImpactNodeKind::Symbol,
            label: if cname.is_empty() {
                m.name.clone()
            } else {
                pair.clone()
            },
            file: Some(m.file.clone()),
            line: Some(m.line),
        };
        if m.id == selector || full == selector {
            exact.insert(seed);
        } else if pair == selector || m.name == selector {
            short.insert(seed);
        }
    }
}

fn collect_domain_symbols(
    domain: &DomainModel,
    selector: &str,
    exact: &mut BTreeSet<ResolvedSeed>,
    short: &mut BTreeSet<ResolvedSeed>,
) {
    for ent in &domain.entities {
        let seed = ResolvedSeed {
            id: format!("entity:{}", ent.id),
            kind: ImpactNodeKind::Entity,
            label: ent.name.clone(),
            file: Some(ent.file.clone()),
            line: Some(ent.line),
        };
        if ent.id == selector {
            exact.insert(seed);
        } else if ent.name == selector {
            short.insert(seed);
        }
    }
    for uc in &domain.use_cases {
        let seed = ResolvedSeed {
            id: format!("use_case:{}", uc.id),
            kind: ImpactNodeKind::UseCase,
            label: uc.name.clone(),
            file: Some(uc.file.clone()),
            line: Some(uc.line),
        };
        if uc.id == selector {
            exact.insert(seed);
        } else if uc.name == selector {
            short.insert(seed);
        }
    }
}

fn collect_data_contracts(
    topo: &ServiceTopology,
    selector: &str,
    found: &mut BTreeMap<String, ResolvedSeed>,
) {
    for c in &topo.data_contracts.contracts {
        if c.id == selector || c.name == selector {
            insert_seed(
                found,
                format!("data_contract:{}", c.id),
                ImpactNodeKind::DataContract,
                c.name.clone(),
                Some(c.file.clone()),
                u32::try_from(c.line).ok(),
            );
        }
    }
    for m in &topo.semantic_models.models {
        for ds in &m.datasets {
            let qualified = format!("{}.{}", m.name, ds.name);
            if qualified == selector || ds.name == selector || m.name == selector {
                insert_seed(
                    found,
                    format!("semantic_dataset:{qualified}"),
                    ImpactNodeKind::SemanticDataset,
                    qualified,
                    Some(m.file.clone()),
                    u32::try_from(ds.line).ok(),
                );
            }
        }
    }
}

fn collect_api_contracts(
    api: &ApiContractReport,
    selector: &str,
    found: &mut BTreeMap<String, ResolvedSeed>,
) {
    for c in &api.contracts {
        if c.provider == selector || c.source_path == selector {
            insert_seed(
                found,
                format!("api_contract:{}", c.provider),
                ImpactNodeKind::ApiContract,
                c.provider.clone(),
                Some(c.source_path.clone()),
                None,
            );
        }
        for op in &c.operations {
            if op.id == selector || op.operation_id.as_deref() == Some(selector) {
                insert_seed(
                    found,
                    format!("api_contract:{}:{}", c.provider, op.id),
                    ImpactNodeKind::ApiContract,
                    op.id.clone(),
                    Some(c.source_path.clone()),
                    None,
                );
            }
        }
    }
}

fn collect_graphql_contracts(
    gql: &GraphqlReport,
    selector: &str,
    found: &mut BTreeMap<String, ResolvedSeed>,
) {
    for schema in &gql.schemas {
        let provider = schema.provider.as_deref().unwrap_or("graphql");
        for coord in &schema.operations {
            if coord == selector || format!("{provider}:{coord}") == selector {
                insert_seed(
                    found,
                    format!("graphql_operation:{provider}:{coord}"),
                    ImpactNodeKind::GraphqlOperation,
                    coord.clone(),
                    schema.files.first().cloned(),
                    None,
                );
            }
        }
        if schema.provider.as_deref() == Some(selector) {
            insert_seed(
                found,
                format!("api_contract:graphql:{provider}"),
                ImpactNodeKind::ApiContract,
                format!("graphql:{provider}"),
                schema.files.first().cloned(),
                None,
            );
        }
    }
}
