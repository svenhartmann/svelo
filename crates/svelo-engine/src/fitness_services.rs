//! Service-, datastore-, ODCS-contract-, event-handler, and service-self-call
//! fitness evaluators (`forbid_shared_table`, `forbid_direct_table_access`,
//! `forbid_sync_call_from_event_handler`, `forbid_service_self_call`) with lazy
//! topology loading (ADR 0032, ADR 0035).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use svelo_analysis::{
    CompiledSelector, NodeAttributes, NodeMeta, fitness_empty_scope_finding, fitness_finding_id,
};
use svelo_core::{
    AccessMode, CustomRule, DataContractObject, Finding, FindingKind, FitnessRuleKind, NodeId, Ref,
    RouteStep, ServiceDependencyKind, ServiceEvidence, ServiceRoute, ServiceSelfCall,
    ServiceTopology, SharedDatastore, SharedDatastoreScope, StringOrList, SveloError,
    TableRuleMode, schemas_match,
};

use crate::fitness_service_names::{ServiceNameIndex, is_bare_compose_id};

const MAX_EVIDENCE_REFS: usize = 10;

/// Shared read-only inputs for evaluating service/datastore fitness rules.
pub struct ServiceEvalContext<'a> {
    pub root: &'a Path,
    pub attrs: &'a NodeAttributes,
    pub source_paths: &'a BTreeMap<String, String>,
}

struct EvalLookup<'a> {
    rev_paths: &'a HashMap<&'a str, NodeId>,
    service_names: &'a ServiceNameIndex<'a>,
}

struct SharedTableException {
    service: Option<GlobSet>,
    table: GlobSet,
}

struct CompiledFilter {
    node: CompiledSelector,
    table: Option<GlobSet>,
    raw_service: Option<GlobSet>,
}

/// Evaluate all service/datastore fitness rules, invoking `svelo_services::analyze_services`
/// lazily at most once and only when at least one service rule is present.
#[tracing::instrument(skip_all)]
pub fn evaluate_service_rules(
    ctx: &ServiceEvalContext<'_>,
    rules: &[CustomRule],
) -> Result<Vec<Finding>, SveloError> {
    evaluate_service_rules_with(ctx, rules, || svelo_services::analyze_services(ctx.root))
}

/// Evaluate all service/datastore fitness rules using a caller-supplied lazy topology loader.
pub fn evaluate_service_rules_with<F>(
    ctx: &ServiceEvalContext<'_>,
    rules: &[CustomRule],
    load_topology: F,
) -> Result<Vec<Finding>, SveloError>
where
    F: FnOnce() -> Result<ServiceTopology, SveloError>,
{
    let active: Vec<&CustomRule> = rules
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                Some(
                    FitnessRuleKind::ForbidSharedTable
                        | FitnessRuleKind::ForbidDirectTableAccess
                        | FitnessRuleKind::ForbidSyncCallFromEventHandler
                        | FitnessRuleKind::ForbidServiceSelfCall
                )
            )
        })
        .collect();
    if active.is_empty() {
        return Ok(Vec::new());
    }
    let topology = load_topology()?;
    let service_names = ServiceNameIndex::build(&topology);
    let by_path: HashMap<&str, NodeId> = ctx
        .attrs
        .nodes
        .iter()
        .map(|(&id, meta)| (meta.path.as_str(), id))
        .collect();
    let rev_paths: HashMap<&str, NodeId> = ctx
        .source_paths
        .iter()
        .filter_map(|(n, rel)| by_path.get(n.as_str()).map(|&id| (rel.as_str(), id)))
        .collect();
    let lookup = EvalLookup {
        rev_paths: &rev_paths,
        service_names: &service_names,
    };

    let mut findings = Vec::new();
    for rule in active {
        match rule.kind {
            Some(FitnessRuleKind::ForbidSharedTable) => {
                evaluate_shared_table_rule(&topology, &service_names, rule, &mut findings)?;
            }
            Some(FitnessRuleKind::ForbidDirectTableAccess) => {
                evaluate_direct_table_access_rule(ctx, &topology, &lookup, rule, &mut findings)?;
            }
            Some(FitnessRuleKind::ForbidSyncCallFromEventHandler) => {
                evaluate_sync_from_event_rule(ctx, &topology, &lookup, rule, &mut findings)?;
            }
            Some(FitnessRuleKind::ForbidServiceSelfCall) => {
                SelfCallEvaluator::evaluate(&topology, &service_names, rule, &mut findings)?;
            }
            _ => {}
        }
    }
    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(findings)
}

fn evaluate_shared_table_rule(
    topology: &ServiceTopology,
    service_names: &ServiceNameIndex<'_>,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let mode = rule.access_mode.unwrap_or_default();
    let unless_contracted = rule.unless_contracted.unwrap_or(false);
    let scope_filter = match &rule.scope {
        Some(list) => Some(CompiledFilter::compile(list.as_slice(), true)?),
        None => None,
    };
    if let Some(filter) = &scope_filter {
        let any_table = filter
            .table
            .as_ref()
            .is_some_and(|g| service_names.any_table_matches(g));
        let any_svc = filter
            .raw_service
            .as_ref()
            .is_some_and(|g| service_names.any_service_matches(g));
        if !any_table && !any_svc {
            out.push(fitness_empty_scope_finding(
                &rule.id,
                "shared table scope selector",
            ));
            return Ok(());
        }
    }
    let exceptions = compile_shared_table_unless(rule.unless.as_ref())?;
    let opts = SharedRuleOpts {
        mode,
        unless_contracted,
        scope_filter: scope_filter.as_ref(),
        exceptions: &exceptions,
        service_names,
    };

    for shared in &topology.datastores.shared {
        if shared.scope != SharedDatastoreScope::Table {
            continue;
        }
        for table in &shared.tables {
            check_one_shared_table(topology, shared, table, rule, &opts, out);
        }
    }
    Ok(())
}

struct SharedRuleOpts<'a> {
    mode: TableRuleMode,
    unless_contracted: bool,
    scope_filter: Option<&'a CompiledFilter>,
    exceptions: &'a [SharedTableException],
    service_names: &'a ServiceNameIndex<'a>,
}

fn check_one_shared_table(
    topology: &ServiceTopology,
    shared: &SharedDatastore,
    table: &str,
    rule: &CustomRule,
    opts: &SharedRuleOpts<'_>,
    out: &mut Vec<Finding>,
) {
    let writers = shared
        .writers
        .iter()
        .find(|w| w.table == table)
        .map(|w| w.services.as_slice())
        .unwrap_or(&[]);
    if opts.mode == TableRuleMode::Write && writers.is_empty() {
        return;
    }
    if let Some(filter) = opts.scope_filter
        && !filter.table.as_ref().is_some_and(|g| g.is_match(table))
        && !filter
            .raw_service
            .as_ref()
            .is_some_and(|g| opts.service_names.any_in_matches(g, &shared.services))
    {
        return;
    }
    if is_shared_table_exempted(table, &shared.services, opts.exceptions, opts.service_names) {
        return;
    }
    let schemas = shared_table_schemas(topology, &shared.services, table);
    if opts.unless_contracted
        && shared_table_has_active_contract(
            topology,
            table,
            &schemas,
            opts.mode == TableRuleMode::Write,
        )
    {
        return;
    }
    let involved: Vec<String> = if opts.mode == TableRuleMode::Write {
        writers.to_vec()
    } else {
        shared.services.clone()
    };
    let db = shared.database.as_deref().unwrap_or(&shared.datastore);
    let detail = if rule.message.trim().is_empty() {
        format!(
            "Rule {:?}: shared table {:?} in {:?} accessed by {}.",
            rule.id,
            table,
            db,
            involved.join(", ")
        )
    } else {
        format!(
            "{} (table={table}, services={})",
            rule.message.trim(),
            involved.join(", ")
        )
    };
    out.push(Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(
            &rule.id,
            FitnessRuleKind::ForbidSharedTable,
            &[&shared.datastore, db, table],
        ),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: collect_shared_table_evidence(topology, &involved, table),
        nodes: involved,
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    });
}

fn is_shared_table_exempted(
    table: &str,
    services: &[String],
    exceptions: &[SharedTableException],
    service_names: &ServiceNameIndex<'_>,
) -> bool {
    if exceptions
        .iter()
        .any(|ex| ex.service.is_none() && ex.table.is_match(table))
    {
        return true;
    }
    let remaining = services
        .iter()
        .filter(|svc| {
            !exceptions.iter().any(|ex| {
                ex.table.is_match(table)
                    && ex
                        .service
                        .as_ref()
                        .is_some_and(|g| service_names.matches_glob(g, svc.as_str()))
            })
        })
        .count();
    remaining < 2
}

fn shared_table_schemas(
    topology: &ServiceTopology,
    services: &[String],
    table: &str,
) -> Vec<Option<String>> {
    let mut schemas = BTreeSet::new();
    for entry in &topology.datastores.tables {
        if entry.name == table && services.contains(&entry.service) {
            schemas.insert(entry.schema.clone());
        }
    }
    for entry in &topology.datastores.accesses {
        if entry.table == table && services.contains(&entry.service) {
            schemas.insert(entry.schema.clone());
        }
    }
    if schemas.is_empty() {
        vec![None]
    } else {
        schemas.into_iter().collect()
    }
}

/// Exempts a shared table iff an active ODCS contract in `ServiceTopology.data_contracts`
/// covers `(schema, table)` via `schemas_match` and (under `write`) has no
/// `contract_undeclared_writer` finding.
fn shared_table_has_active_contract(
    topology: &ServiceTopology,
    table: &str,
    table_schemas: &[Option<String>],
    require_declared_writers: bool,
) -> bool {
    for contract in &topology.data_contracts.contracts {
        if !contract.status.is_empty() && !contract.status.eq_ignore_ascii_case("active") {
            continue;
        }
        let matching_obj = contract.objects.iter().any(|obj| {
            !obj.deprecated
                && normalized_odcs_table(obj) == table
                && table_schemas
                    .iter()
                    .all(|schema| schemas_match(obj.schema.as_deref(), schema.as_deref()))
        });
        if !matching_obj {
            continue;
        }
        let undeclared_writer = require_declared_writers
            && topology.data_contracts.findings.iter().any(|f| {
                f.kind == "contract_undeclared_writer"
                    && f.contract_id == contract.id
                    && f.subject == table
            });
        if !undeclared_writer {
            return true;
        }
    }
    false
}

fn normalized_odcs_table(obj: &DataContractObject) -> String {
    obj.physical_name
        .as_deref()
        .unwrap_or(&obj.name)
        .trim()
        .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
        .to_ascii_lowercase()
}

fn collect_shared_table_evidence(
    topology: &ServiceTopology,
    services: &[String],
    table: &str,
) -> Vec<Ref> {
    let mut refs = Vec::new();
    let mut push = |items: &[ServiceEvidence]| {
        for ev in items {
            refs.push(Ref {
                file: ev.file.clone(),
                line: ev.line.unwrap_or(1),
                raw: ev.description.clone(),
            });
        }
    };
    for access in &topology.datastores.accesses {
        if access.table == table && services.contains(&access.service) {
            push(&access.evidence);
        }
    }
    for tbl in &topology.datastores.tables {
        if tbl.name == table && services.contains(&tbl.service) {
            push(&tbl.evidence);
        }
    }
    dedup_owned_refs(refs)
}

fn evaluate_direct_table_access_rule(
    ctx: &ServiceEvalContext<'_>,
    topology: &ServiceTopology,
    lookup: &EvalLookup<'_>,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let mode = rule.access_mode.unwrap_or_default();
    let scope = CompiledFilter::compile(
        rule.scope.as_ref().map_or(&[], StringOrList::as_slice),
        false,
    )?;
    let unless = CompiledFilter::compile(
        rule.unless.as_ref().map_or(&[], StringOrList::as_slice),
        false,
    )?;

    let mut grouped: BTreeMap<(String, String), Vec<Ref>> = BTreeMap::new();
    for access in &topology.datastores.accesses {
        if mode == TableRuleMode::Write && access.mode != AccessMode::Write {
            continue;
        }
        record_direct_evidence(
            ctx,
            lookup,
            &scope,
            &unless,
            (&access.service, &access.table, &access.evidence),
            &mut grouped,
        );
    }
    if mode == TableRuleMode::Any {
        for tbl in &topology.datastores.tables {
            record_direct_evidence(
                ctx,
                lookup,
                &scope,
                &unless,
                (&tbl.service, &tbl.name, &tbl.evidence),
                &mut grouped,
            );
        }
    }
    if grouped.is_empty() && scope_matches_zero_nodes(ctx, &scope, lookup.service_names) {
        out.push(fitness_empty_scope_finding(&rule.id, "scope selector"));
        return Ok(());
    }
    for ((file_key, table), refs) in grouped {
        let detail = if rule.message.trim().is_empty() {
            format!(
                "Rule {:?}: direct table access to {:?} in {file_key}.",
                rule.id, table
            )
        } else {
            format!("{} ({file_key} -> table {table})", rule.message.trim())
        };
        out.push(Finding {
            kind: FindingKind::FitnessRule,
            id: fitness_finding_id(
                &rule.id,
                FitnessRuleKind::ForbidDirectTableAccess,
                &[&file_key, &table],
            ),
            severity: rule.severity.to_severity(),
            message: Some(detail),
            evidence: dedup_owned_refs(refs),
            nodes: vec![file_key],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        });
    }
    Ok(())
}

fn record_direct_evidence(
    ctx: &ServiceEvalContext<'_>,
    lookup: &EvalLookup<'_>,
    scope: &CompiledFilter,
    unless: &CompiledFilter,
    item: (&str, &str, &[ServiceEvidence]),
    grouped: &mut BTreeMap<(String, String), Vec<Ref>>,
) {
    let (service, table, evidence) = item;
    for ev in evidence {
        let meta = resolve_evidence_meta(ctx, lookup.rev_paths, &ev.file, service);
        if !scope.matches(&meta, &ev.file, service, Some(table), lookup.service_names) {
            continue;
        }
        if unless.matches(&meta, &ev.file, service, Some(table), lookup.service_names) {
            continue;
        }
        grouped
            .entry((meta.path.clone(), table.to_string()))
            .or_default()
            .push(Ref {
                file: ev.file.clone(),
                line: ev.line.unwrap_or(1),
                raw: ev.description.clone(),
            });
    }
}

fn evaluate_sync_from_event_rule(
    ctx: &ServiceEvalContext<'_>,
    topology: &ServiceTopology,
    lookup: &EvalLookup<'_>,
    rule: &CustomRule,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let scope = rule
        .scope
        .as_ref()
        .map(|list| CompiledFilter::compile(list.as_slice(), true))
        .transpose()?;
    let unless_pairs = compile_event_unless(rule.unless.as_ref())?;
    let names = lookup.service_names;

    for route in &topology.routes {
        if !route.method.eq_ignore_ascii_case("EVENT") {
            continue;
        }
        let meta = resolve_evidence_meta(ctx, lookup.rev_paths, &route.file, &route.service);
        let hit = |f: &CompiledFilter| f.matches(&meta, &route.file, &route.service, None, names);
        if scope.as_ref().is_some_and(|f| !hit(f)) {
            continue;
        }
        for step in &route.steps {
            if step.method.eq_ignore_ascii_case("EVENT") {
                continue;
            }
            let exempted = unless_pairs.iter().any(|(from_f, to_f)| {
                hit(from_f)
                    && to_f
                        .raw_service
                        .as_ref()
                        .is_some_and(|g| names.matches_glob(g, &step.to))
            });
            if exempted {
                continue;
            }
            out.push(build_sync_event_finding(rule, route, step));
        }
    }
    Ok(())
}

fn build_sync_event_finding(rule: &CustomRule, route: &ServiceRoute, step: &RouteStep) -> Finding {
    let detail = if rule.message.trim().is_empty() {
        format!(
            "Rule {:?}: event handler {} ({}) makes synchronous {} call to {} ({}).",
            rule.id, route.path, route.service, step.method, step.to, step.path
        )
    } else {
        format!(
            "{} ({} {} -> {} {} {})",
            rule.message.trim(),
            route.service,
            route.path,
            step.to,
            step.method,
            step.path
        )
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(
            &rule.id,
            FitnessRuleKind::ForbidSyncCallFromEventHandler,
            &[
                &route.service,
                &route.path,
                &step.to,
                &step.method,
                &step.path,
            ],
        ),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: vec![Ref {
            file: route.file.clone(),
            line: step.line,
            raw: format!(
                "{} {} -> {} {} {}",
                route.method, route.path, step.to, step.method, step.path
            ),
        }],
        nodes: vec![route.service.clone(), step.to.clone()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

impl CompiledFilter {
    fn compile(patterns: &[String], bare_matches_service: bool) -> Result<Self, SveloError> {
        let mut node_patterns = Vec::with_capacity(patterns.len());
        let mut table_b = GlobSetBuilder::new();
        let mut svc_b = GlobSetBuilder::new();
        let (mut has_table, mut has_svc) = (false, false);
        for raw in patterns {
            let trimmed = raw.trim();
            if let Some(rest) = trimmed.strip_prefix("table:") {
                table_b.add(compile_glob(rest)?);
                has_table = true;
                node_patterns.push(raw.clone());
            } else if let Some(rest) = trimmed.strip_prefix("service:") {
                svc_b.add(compile_glob(rest)?);
                has_svc = true;
                node_patterns.push(raw.clone());
            } else if bare_matches_service && is_bare_compose_id(trimmed) {
                svc_b.add(compile_glob(trimmed)?);
                has_svc = true;
            } else {
                if bare_matches_service && !trimmed.contains(':') {
                    svc_b.add(compile_glob(trimmed)?);
                    has_svc = true;
                }
                node_patterns.push(raw.clone());
            }
        }
        let node = CompiledSelector::compile(&node_patterns)?;
        let table = has_table
            .then(|| {
                table_b
                    .build()
                    .map_err(|e| SveloError::Config(e.to_string()))
            })
            .transpose()?;
        let raw_service = has_svc
            .then(|| svc_b.build().map_err(|e| SveloError::Config(e.to_string())))
            .transpose()?;
        Ok(Self {
            node,
            table,
            raw_service,
        })
    }

    fn matches(
        &self,
        meta: &NodeMeta,
        raw_file: &str,
        service: &str,
        table: Option<&str>,
        service_names: &ServiceNameIndex<'_>,
    ) -> bool {
        if self.node.matches(meta) {
            return true;
        }
        if meta.path != raw_file {
            let raw_meta = NodeMeta {
                path: raw_file.to_string(),
                layer: meta.layer.clone(),
                owners: meta.owners.clone(),
                service: Some(service.to_string()),
            };
            if self.node.matches(&raw_meta) {
                return true;
            }
        }
        if let Some(tbl) = table
            && self.table.as_ref().is_some_and(|g| g.is_match(tbl))
        {
            return true;
        }
        self.raw_service.as_ref().is_some_and(|g| {
            service_names.matches_glob(g, service)
                || meta
                    .service
                    .as_deref()
                    .is_some_and(|s| s != service && service_names.matches_glob(g, s))
        })
    }
}

fn compile_shared_table_unless(
    list: Option<&StringOrList>,
) -> Result<Vec<SharedTableException>, SveloError> {
    let Some(entries) = list else {
        return Ok(Vec::new());
    };
    let make_set = |pattern: &str| -> Result<GlobSet, SveloError> {
        let mut builder = GlobSetBuilder::new();
        builder.add(compile_glob(pattern)?);
        builder
            .build()
            .map_err(|e| SveloError::Config(e.to_string()))
    };
    let mut out = Vec::with_capacity(entries.len());
    for raw in entries.iter() {
        let (svc_opt, tbl_pat) =
            if let Some((left, right)) = raw.split_once("->") {
                let svc = left.trim();
                let svc_pat = svc.strip_prefix("service:").unwrap_or(svc);
                let tbl = right.trim().strip_prefix("table:").ok_or_else(|| {
                    SveloError::Config(format!("expected table:<glob> in {raw:?}"))
                })?;
                (Some(make_set(svc_pat)?), tbl)
            } else {
                let tbl = raw.trim().strip_prefix("table:").ok_or_else(|| {
                    SveloError::Config(format!("expected table:<glob> in {raw:?}"))
                })?;
                (None, tbl)
            };
        out.push(SharedTableException {
            service: svc_opt,
            table: make_set(tbl_pat)?,
        });
    }
    Ok(out)
}

fn compile_event_unless(
    list: Option<&StringOrList>,
) -> Result<Vec<(CompiledFilter, CompiledFilter)>, SveloError> {
    let Some(entries) = list else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(entries.len());
    for raw in entries.iter() {
        let (left, right) = raw
            .split_once("->")
            .ok_or_else(|| SveloError::Config(format!("edge exception {raw:?} requires '->'")))?;
        out.push((
            CompiledFilter::compile(&[left.trim().to_string()], true)?,
            CompiledFilter::compile(&[right.trim().to_string()], true)?,
        ));
    }
    Ok(out)
}

fn resolve_evidence_meta(
    ctx: &ServiceEvalContext<'_>,
    rev_paths: &HashMap<&str, NodeId>,
    file: &str,
    service: &str,
) -> NodeMeta {
    if let Some(&id) = rev_paths.get(file)
        && let Some(meta) = ctx.attrs.nodes.get(&id)
    {
        let mut cloned = meta.clone();
        if cloned.service.is_none() && !service.is_empty() {
            cloned.service = Some(service.to_string());
        }
        return cloned;
    }
    NodeMeta {
        path: file.to_string(),
        layer: None,
        owners: Vec::new(),
        service: (!service.is_empty()).then(|| service.to_string()),
    }
}

fn scope_matches_zero_nodes(
    ctx: &ServiceEvalContext<'_>,
    scope: &CompiledFilter,
    service_names: &ServiceNameIndex<'_>,
) -> bool {
    !ctx.attrs.nodes.is_empty()
        && !ctx
            .attrs
            .nodes
            .values()
            .any(|meta| scope.node.matches(meta))
        && !scope
            .raw_service
            .as_ref()
            .is_some_and(|g| service_names.any_service_matches(g))
}

fn dedup_owned_refs(mut refs: Vec<Ref>) -> Vec<Ref> {
    refs.sort_by(|a, b| (&a.file, a.line, &a.raw).cmp(&(&b.file, b.line, &b.raw)));
    refs.dedup();
    refs.truncate(MAX_EVIDENCE_REFS);
    refs
}

fn compile_glob(pattern: &str) -> Result<Glob, SveloError> {
    Glob::new(pattern).map_err(|e| SveloError::Config(format!("invalid glob {pattern:?}: {e}")))
}

struct SelfCallEvaluator<'a> {
    topology: &'a ServiceTopology,
    rule: &'a CustomRule,
    scope: Option<CompiledFilter>,
    unless: Option<CompiledFilter>,
    service_names: &'a ServiceNameIndex<'a>,
}

impl<'a> SelfCallEvaluator<'a> {
    fn evaluate(
        topology: &'a ServiceTopology,
        service_names: &'a ServiceNameIndex<'a>,
        rule: &'a CustomRule,
        out: &mut Vec<Finding>,
    ) -> Result<(), SveloError> {
        let scope = match &rule.scope {
            Some(list) => Some(CompiledFilter::compile(list.as_slice(), true)?),
            None => None,
        };
        let unless = match &rule.unless {
            Some(list) => Some(CompiledFilter::compile(list.as_slice(), true)?),
            None => None,
        };
        let eval = Self {
            topology,
            rule,
            scope,
            unless,
            service_names,
        };
        if eval.scope.is_some() && !eval.scope_matches_any_known_service() {
            out.push(fitness_empty_scope_finding(
                &rule.id,
                "service scope selector",
            ));
            return Ok(());
        }
        for self_call in &topology.self_calls {
            eval.check_one(self_call, out);
        }
        Ok(())
    }

    fn scope_matches_any_known_service(&self) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        if scope
            .raw_service
            .as_ref()
            .is_some_and(|g| self.service_names.any_service_matches(g))
        {
            return true;
        }
        if scope.raw_service.is_some() {
            return false;
        }
        self.topology.services.iter().any(|svc| {
            svc.build_context
                .as_deref()
                .is_some_and(|ctx| Self::filter_matches_path(scope, ctx))
        }) || self.topology.self_calls.iter().any(|sc| {
            sc.evidence
                .iter()
                .any(|ev| Self::filter_matches_path(scope, &ev.file))
        })
    }

    fn check_one(&self, sc: &'a ServiceSelfCall, out: &mut Vec<Finding>) {
        if let Some(scope) = &self.scope {
            let in_scope = scope
                .raw_service
                .as_ref()
                .is_some_and(|g| self.service_names.matches_glob(g, &sc.service))
                || (scope.raw_service.is_none()
                    && sc
                        .evidence
                        .iter()
                        .any(|ev| Self::filter_matches_path(scope, &ev.file)));
            if !in_scope {
                return;
            }
        }
        if let Some(unless) = &self.unless
            && unless
                .raw_service
                .as_ref()
                .is_some_and(|g| self.service_names.matches_glob(g, &sc.service))
        {
            return;
        }
        let remaining: Vec<&ServiceEvidence> = sc
            .evidence
            .iter()
            .filter(|ev| {
                self.unless
                    .as_ref()
                    .is_none_or(|u| !Self::filter_matches_path(u, &ev.file))
            })
            .collect();
        if !sc.evidence.is_empty() && remaining.is_empty() {
            return;
        }
        out.push(self.build_finding(sc, &remaining));
    }

    fn build_finding(&self, sc: &ServiceSelfCall, remaining: &[&ServiceEvidence]) -> Finding {
        let kind_label = Self::kind_label(sc.kind);
        let detail = if self.rule.message.trim().is_empty() {
            format!(
                "Rule {:?}: service {:?} makes a {} self-call; replace with an in-process call or extract shared logic.",
                self.rule.id, sc.service, kind_label
            )
        } else {
            format!(
                "{} (service={}, kind={kind_label})",
                self.rule.message.trim(),
                sc.service
            )
        };
        let refs = remaining
            .iter()
            .map(|ev| Ref {
                file: ev.file.clone(),
                line: ev.line.unwrap_or(1),
                raw: ev.description.clone(),
            })
            .collect();
        Finding {
            kind: FindingKind::FitnessRule,
            id: fitness_finding_id(
                &self.rule.id,
                FitnessRuleKind::ForbidServiceSelfCall,
                &[&sc.service, kind_label],
            ),
            severity: self.rule.severity.to_severity(),
            message: Some(detail),
            evidence: dedup_owned_refs(refs),
            nodes: vec![sc.service.clone()],
            edge_count: remaining.iter().filter(|e| e.line.is_some()).count().max(1) as u32,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
        }
    }

    fn filter_matches_path(filter: &CompiledFilter, path: &str) -> bool {
        let meta = NodeMeta {
            path: path.to_string(),
            layer: None,
            owners: Vec::new(),
            service: None,
        };
        filter.node.matches(&meta)
    }

    fn kind_label(kind: ServiceDependencyKind) -> &'static str {
        match kind {
            ServiceDependencyKind::HttpCall => "http_call",
            ServiceDependencyKind::GrpcCall => "grpc_call",
            ServiceDependencyKind::Event => "event",
            ServiceDependencyKind::Startup => "startup",
            ServiceDependencyKind::ConfiguredHttp => "configured_http",
            ServiceDependencyKind::ConfiguredReference => "configured_reference",
        }
    }
}
