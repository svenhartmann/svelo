//! Data ↔ Code ↔ Domain correlation and honest evidence gaps (ADR 0028, Ticket 03).
use crate::impact::graph_builder::{ImpactGraph, evidence_from_service, file_id, table_key};
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::domain_model::DomainModel;
use svelo_core::{
    AccessMode, CallAnalysis, DbObject, DbObjectKind, EdgeProvenance, Graph, ImpactEdgeRelation,
    ImpactEvidence, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNodeKind, NodeKind,
    ServiceEvidence, ServiceTable, ServiceTopology, TableAccess,
};

/// Optional inputs consumed by the Data/Code/Domain correlator.
#[derive(Debug, Default)]
pub struct DataCodeDomainInput<'a> {
    pub graph: Option<&'a Graph>,
    pub calls: Option<&'a CallAnalysis>,
    pub services: Option<&'a ServiceTopology>,
    pub domain: Option<&'a DomainModel>,
    /// Optional repo-relative file path per `NodeId` when `Graph` stripped source roots.
    pub node_files: Option<&'a BTreeMap<svelo_core::NodeId, String>>,
}

/// Correlates Data ↔ Data, Data ↔ Code/Service/Domain, Code ↔ Code, and
/// Domain-internal links into `out`, recording every honest evidence gap.
pub fn correlate_data_code_domain(out: &mut ImpactGraph, input: &DataCodeDomainInput<'_>) {
    let mut table_files = BTreeMap::new();
    if let Some(topo) = input.services {
        let mut data = DataCorrelator {
            out,
            table_files: &mut table_files,
            table_has_access: BTreeSet::new(),
        };
        data.run(topo);
    }
    let mut code = CodeDomainCorrelator {
        out,
        table_files: &table_files,
    };
    code.run(input);
}

struct DataCorrelator<'a> {
    out: &'a mut ImpactGraph,
    table_files: &'a mut BTreeMap<String, BTreeSet<String>>,
    table_has_access: BTreeSet<String>,
}

impl DataCorrelator<'_> {
    fn run(&mut self, topo: &ServiceTopology) {
        self.correlate_tables(topo);
        for obj in &topo.datastores.objects {
            self.correlate_one_db_object(obj);
        }
        for access in &topo.datastores.accesses {
            self.correlate_one_access(access);
        }
        self.collect_sql_gaps(topo);
        self.collect_column_conservative_gaps(topo);
    }

    fn correlate_tables(&mut self, topo: &ServiceTopology) {
        for tbl in &topo.datastores.tables {
            let tkey = table_key(tbl.schema.as_deref(), &tbl.name);
            let ev0 = tbl.evidence.first();
            let tid = self.out.ensure_node(
                &format!("table:{tkey}"),
                ImpactNodeKind::Table,
                tkey.clone(),
                ev0.map(|e| e.file.clone()),
                ev0.and_then(|e| e.line),
            );
            self.correlate_table_columns(tbl, &tkey, tid);
            self.correlate_table_fks(tbl, &tkey, tid);
            self.correlate_table_owners(tbl, &tkey, tid);
        }
    }

    fn correlate_table_columns(&mut self, tbl: &ServiceTable, tkey: &str, tid: usize) {
        let ev0 = tbl.evidence.first();
        for col in &tbl.columns {
            let ckey = format!("{tkey}.{}", col.name.to_ascii_lowercase());
            let cid = self.out.ensure_node(
                &format!("column:{ckey}"),
                ImpactNodeKind::Column,
                ckey,
                ev0.map(|e| e.file.clone()),
                ev0.and_then(|e| e.line),
            );
            self.out
                .set_metadata(cid, "data_type", col.data_type.clone());
            self.out
                .set_metadata(cid, "nullable", col.nullable.to_string());
            self.out.add_edge(
                tid,
                cid,
                ImpactEdgeRelation::DefinesSchema,
                EdgeProvenance::SqlDdl,
                ev0.map(evidence_from_service),
            );
        }
    }

    fn correlate_table_fks(&mut self, tbl: &ServiceTable, tkey: &str, tid: usize) {
        let ev0 = tbl.evidence.first();
        for fk in &tbl.foreign_keys {
            let ref_key = table_key(fk.referred_schema.as_deref(), &fk.referred_table);
            let ref_tid = self.out.ensure_node(
                &format!("table:{ref_key}"),
                ImpactNodeKind::Table,
                ref_key.clone(),
                None,
                None,
            );
            self.out.add_edge(
                tid,
                ref_tid,
                ImpactEdgeRelation::ForeignKey,
                EdgeProvenance::SqlDdl,
                ev0.map(evidence_from_service),
            );
            for (src_col, dst_col) in fk.columns.iter().zip(&fk.referred_columns) {
                let s_ckey = format!("{tkey}.{}", src_col.to_ascii_lowercase());
                let d_ckey = format!("{ref_key}.{}", dst_col.to_ascii_lowercase());
                let s_cid = self.out.ensure_node(
                    &format!("column:{s_ckey}"),
                    ImpactNodeKind::Column,
                    s_ckey,
                    ev0.map(|e| e.file.clone()),
                    ev0.and_then(|e| e.line),
                );
                let d_cid = self.out.ensure_node(
                    &format!("column:{d_ckey}"),
                    ImpactNodeKind::Column,
                    d_ckey,
                    None,
                    None,
                );
                self.out.add_edge(
                    s_cid,
                    d_cid,
                    ImpactEdgeRelation::ForeignKey,
                    EdgeProvenance::SqlDdl,
                    ev0.map(evidence_from_service),
                );
            }
        }
    }

    fn correlate_table_owners(&mut self, tbl: &ServiceTable, tkey: &str, tid: usize) {
        let svc_idx = (!tbl.service.is_empty()).then(|| {
            self.out.ensure_node(
                &format!("service:{}", tbl.service),
                ImpactNodeKind::Service,
                tbl.service.clone(),
                None,
                None,
            )
        });
        for ev in &tbl.evidence {
            let (prov, rel) = classify_table_provenance(ev);
            let iev = evidence_from_service(ev);
            if !ev.file.is_empty() {
                self.table_files
                    .entry(tkey.to_string())
                    .or_default()
                    .insert(ev.file.clone());
                self.table_has_access.insert(tkey.to_string());
                let fidx = self.out.ensure_node(
                    &file_id(&ev.file),
                    ImpactNodeKind::File,
                    ev.file.clone(),
                    Some(ev.file.clone()),
                    None,
                );
                self.out.add_edge(fidx, tid, rel, prov, Some(iev.clone()));
                if let Some(sidx) = svc_idx {
                    self.out.add_edge(
                        sidx,
                        fidx,
                        ImpactEdgeRelation::Imports,
                        prov,
                        Some(iev.clone()),
                    );
                }
            }
            if let Some(sidx) = svc_idx {
                self.out.add_edge(sidx, tid, rel, prov, Some(iev));
            }
        }
        if tbl.evidence.is_empty()
            && let Some(sidx) = svc_idx
        {
            self.out.add_edge(
                sidx,
                tid,
                ImpactEdgeRelation::DefinesSchema,
                EdgeProvenance::SqlDdl,
                None,
            );
        }
    }

    fn correlate_one_db_object(&mut self, obj: &DbObject) {
        let kind_name = db_object_kind_name(obj.kind);
        let okey = table_key(obj.schema.as_deref(), &obj.name);
        let ev0 = obj.evidence.first();
        let oid = self.out.ensure_node(
            &format!("db_object:{kind_name}:{okey}"),
            ImpactNodeKind::DbObject,
            format!("{kind_name} {okey}"),
            ev0.map(|e| e.file.clone()),
            ev0.and_then(|e| e.line),
        );
        let rel = match obj.kind {
            DbObjectKind::Index | DbObjectKind::Trigger => ImpactEdgeRelation::DefinesSchema,
            DbObjectKind::View | DbObjectKind::Procedure | DbObjectKind::Function => {
                ImpactEdgeRelation::Reads
            }
        };
        for tbl_name in &obj.tables {
            let tkey = table_key(obj.schema.as_deref(), tbl_name);
            let tid = self.out.ensure_node(
                &format!("table:{tkey}"),
                ImpactNodeKind::Table,
                tkey,
                None,
                None,
            );
            for ev in &obj.evidence {
                self.out.add_edge(
                    oid,
                    tid,
                    rel,
                    EdgeProvenance::SqlDdl,
                    Some(evidence_from_service(ev)),
                );
            }
            if obj.evidence.is_empty() {
                self.out
                    .add_edge(oid, tid, rel, EdgeProvenance::SqlDdl, None);
            }
        }
    }

    fn correlate_one_access(&mut self, access: &TableAccess) {
        let tkey = table_key(access.schema.as_deref(), &access.table);
        self.table_has_access.insert(tkey.clone());
        let tid = self.out.ensure_node(
            &format!("table:{tkey}"),
            ImpactNodeKind::Table,
            tkey.clone(),
            None,
            None,
        );
        let (rel, mode_tag) = match access.mode {
            AccessMode::Read => (ImpactEdgeRelation::Reads, "read"),
            AccessMode::Write => (ImpactEdgeRelation::Writes, "write"),
        };
        let svc_idx = (!access.service.is_empty()).then(|| {
            self.out.ensure_node(
                &format!("service:{}", access.service),
                ImpactNodeKind::Service,
                access.service.clone(),
                None,
                None,
            )
        });
        for ev in &access.evidence {
            let iev = access_evidence(ev, mode_tag);
            if !ev.file.is_empty() {
                self.table_files
                    .entry(tkey.clone())
                    .or_default()
                    .insert(ev.file.clone());
                let fidx = self.out.ensure_node(
                    &file_id(&ev.file),
                    ImpactNodeKind::File,
                    ev.file.clone(),
                    Some(ev.file.clone()),
                    None,
                );
                self.out.add_edge(
                    fidx,
                    tid,
                    rel,
                    EdgeProvenance::SqlLiteral,
                    Some(iev.clone()),
                );
                if let Some(sidx) = svc_idx {
                    self.out.add_edge(
                        sidx,
                        fidx,
                        ImpactEdgeRelation::Imports,
                        EdgeProvenance::SqlLiteral,
                        Some(iev.clone()),
                    );
                }
            }
            if let Some(sidx) = svc_idx {
                self.out
                    .add_edge(sidx, tid, rel, EdgeProvenance::SqlLiteral, Some(iev));
            }
        }
        if access.evidence.is_empty()
            && let Some(sidx) = svc_idx
        {
            self.out
                .add_edge(sidx, tid, rel, EdgeProvenance::SqlLiteral, None);
        }
    }

    fn collect_sql_gaps(&mut self, topo: &ServiceTopology) {
        for diag in &topo.diagnostics {
            let msg = diag.message.to_ascii_lowercase();
            let kind = if msg.contains("interpolated")
                || msg.contains("non-literal")
                || msg.contains("not a literal")
            {
                Some(ImpactGapKind::NonLiteralTable)
            } else if msg.contains("sql string is built at run time")
                || msg.contains("sql string not read")
                || msg.contains("dynamic sql")
            {
                Some(ImpactGapKind::DynamicSql)
            } else {
                None
            };
            if let Some(kind) = kind {
                self.out.add_gap(ImpactGap {
                    kind,
                    node_id: diag.service.as_ref().map(|s| format!("service:{s}")),
                    layer: Some(ImpactLayer::Data),
                    file: (!diag.file.is_empty()).then(|| diag.file.clone()),
                    line: None,
                    message: diag.message.clone(),
                    project: None,
                });
            }
        }
    }

    fn collect_column_conservative_gaps(&mut self, topo: &ServiceTopology) {
        let mut emitted = BTreeSet::new();
        for tbl in &topo.datastores.tables {
            let tkey = table_key(tbl.schema.as_deref(), &tbl.name);
            if tbl.columns.is_empty()
                || !self.table_has_access.contains(&tkey)
                || !emitted.insert(tkey.clone())
            {
                continue;
            }
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::ColumnLevelConservative,
                node_id: Some(format!("table:{tkey}")),
                layer: Some(ImpactLayer::Data),
                file: tbl.evidence.first().map(|e| e.file.clone()),
                line: tbl.evidence.first().and_then(|e| e.line),
                message: format!(
                    "SQL/ORM accesses on table `{tkey}` are tracked at table granularity; column-level impact is conservative."
                ),
                project: None,
            });
        }
    }
}

struct CodeDomainCorrelator<'a> {
    out: &'a mut ImpactGraph,
    table_files: &'a BTreeMap<String, BTreeSet<String>>,
}

impl CodeDomainCorrelator<'_> {
    fn run(&mut self, input: &DataCodeDomainInput<'_>) {
        if let Some(graph) = input.graph {
            self.correlate_graph_imports(graph, input.node_files);
        }
        if let Some(calls) = input.calls {
            self.correlate_compiler_calls(calls);
        } else if input.graph.is_some() {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::MissingCompiler,
                node_id: None,
                layer: Some(ImpactLayer::Code),
                file: None,
                line: None,
                message:
                    "Compiler call analysis was not provided; using file-level static imports only."
                        .into(),
                project: None,
            });
        }
        if let Some(domain) = input.domain {
            self.correlate_domain(domain);
        }
    }

    fn correlate_graph_imports(
        &mut self,
        graph: &Graph,
        node_files: Option<&BTreeMap<svelo_core::NodeId, String>>,
    ) {
        let mut concrete = BTreeMap::new();
        for node in &graph.nodes {
            if node.kind != NodeKind::File || node.name.ends_with("/*") {
                continue;
            }
            let path = node_files
                .and_then(|m| m.get(&node.id))
                .cloned()
                .unwrap_or_else(|| node.name.clone());
            let idx = self.out.ensure_node(
                &file_id(&path),
                ImpactNodeKind::File,
                path.clone(),
                Some(path),
                None,
            );
            concrete.insert(node.id, idx);
        }
        for edge in &graph.edges {
            let (Some(&from), Some(&to)) = (concrete.get(&edge.from), concrete.get(&edge.to))
            else {
                continue;
            };
            if edge.refs.is_empty() {
                self.out.add_edge(
                    from,
                    to,
                    ImpactEdgeRelation::Imports,
                    EdgeProvenance::StaticImport,
                    None,
                );
                continue;
            }
            for r in &edge.refs {
                self.out.add_edge(
                    from,
                    to,
                    ImpactEdgeRelation::Imports,
                    EdgeProvenance::StaticImport,
                    Some(ImpactEvidence {
                        file: r.file.clone(),
                        line: Some(r.line),
                        detail: r.raw.clone(),
                        project: None,
                    }),
                );
            }
        }
    }

    fn correlate_compiler_calls(&mut self, calls: &CallAnalysis) {
        self.record_compiler_gaps(calls);
        let class_idx = self.correlate_classes(calls);
        self.correlate_subtypes(calls, &class_idx);
        let method_idx = self.correlate_methods(calls, &class_idx);
        self.correlate_call_sites(calls, &class_idx, &method_idx);
    }

    fn record_compiler_gaps(&mut self, calls: &CallAnalysis) {
        if matches!(calls.status.as_str(), "unavailable" | "partial") {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::MissingCompiler,
                node_id: None,
                layer: Some(ImpactLayer::Code),
                file: None,
                line: None,
                message: format!(
                    "Compiler call analysis status is `{}`; file-level imports are used where method calls are absent.",
                    calls.status
                ),
                project: None,
            });
        }
        for a in calls
            .analyzers
            .iter()
            .filter(|a| matches!(a.status.as_str(), "unavailable" | "partial"))
        {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::MissingCompiler,
                node_id: None,
                layer: Some(ImpactLayer::Code),
                file: None,
                line: None,
                message: format!(
                    "Compiler backend `{}` ({}) is `{}`.",
                    a.backend, a.language, a.status
                ),
                project: None,
            });
        }
    }

    fn correlate_classes(&mut self, calls: &CallAnalysis) -> BTreeMap<String, usize> {
        let mut class_idx = BTreeMap::new();
        for cls in &calls.classes {
            let cid = self.out.ensure_node(
                &format!("symbol:{}", cls.id),
                ImpactNodeKind::Symbol,
                cls.name.clone(),
                Some(cls.file.clone()),
                Some(cls.line),
            );
            class_idx.insert(cls.id.clone(), cid);
            if !cls.file.is_empty() {
                let fidx = self.out.ensure_node(
                    &file_id(&cls.file),
                    ImpactNodeKind::File,
                    cls.file.clone(),
                    Some(cls.file.clone()),
                    None,
                );
                let ev = Some(ImpactEvidence {
                    file: cls.file.clone(),
                    line: Some(cls.line),
                    detail: format!("class {}", cls.id),
                    project: None,
                });
                self.out.add_edge(
                    cid,
                    fidx,
                    ImpactEdgeRelation::Imports,
                    EdgeProvenance::CompilerCall,
                    ev.clone(),
                );
                self.out.add_edge(
                    fidx,
                    cid,
                    ImpactEdgeRelation::Calls,
                    EdgeProvenance::CompilerCall,
                    ev,
                );
            }
        }
        class_idx
    }

    fn correlate_subtypes(&mut self, calls: &CallAnalysis, class_idx: &BTreeMap<String, usize>) {
        for cls in &calls.classes {
            let Some(&sub) = class_idx.get(&cls.id) else {
                continue;
            };
            for sup in &cls.supertypes {
                if let Some(&sup_idx) = class_idx.get(sup) {
                    self.out.add_edge(
                        sub,
                        sup_idx,
                        ImpactEdgeRelation::Implements,
                        EdgeProvenance::CompilerCall,
                        Some(ImpactEvidence {
                            file: cls.file.clone(),
                            line: Some(cls.line),
                            detail: format!("{} extends/implements {sup}", cls.id),
                            project: None,
                        }),
                    );
                }
            }
        }
    }

    fn correlate_methods(
        &mut self,
        calls: &CallAnalysis,
        class_idx: &BTreeMap<String, usize>,
    ) -> BTreeMap<String, usize> {
        let mut method_idx = BTreeMap::new();
        for m in &calls.methods {
            let mid = self.out.ensure_node(
                &format!("symbol:{}", m.id),
                ImpactNodeKind::Symbol,
                m.name.clone(),
                Some(m.file.clone()),
                Some(m.line),
            );
            method_idx.insert(m.id.clone(), mid);
            if let Some(&cid) = class_idx.get(&m.class_id) {
                self.out.add_edge(
                    mid,
                    cid,
                    ImpactEdgeRelation::Implements,
                    EdgeProvenance::CompilerCall,
                    Some(ImpactEvidence {
                        file: m.file.clone(),
                        line: Some(m.line),
                        detail: m.signature.clone(),
                        project: None,
                    }),
                );
            }
        }
        method_idx
    }

    fn correlate_call_sites(
        &mut self,
        calls: &CallAnalysis,
        class_idx: &BTreeMap<String, usize>,
        method_idx: &BTreeMap<String, usize>,
    ) {
        for call in calls.calls.iter().filter(|c| c.resolution == "project") {
            let from = call
                .from_method
                .as_deref()
                .and_then(|m| method_idx.get(m).copied())
                .or_else(|| class_idx.get(&call.from_class).copied());
            let to = call
                .to_method
                .as_deref()
                .and_then(|m| method_idx.get(m).copied())
                .or_else(|| {
                    call.to_class
                        .as_deref()
                        .and_then(|c| class_idx.get(c).copied())
                });
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            self.out.add_edge(
                from,
                to,
                ImpactEdgeRelation::Calls,
                EdgeProvenance::CompilerCall,
                Some(ImpactEvidence {
                    file: call.file.clone(),
                    line: Some(call.line),
                    detail: call.code.clone(),
                    project: None,
                }),
            );
        }
    }

    fn correlate_domain(&mut self, domain: &DomainModel) {
        let file_to_tables = invert_table_files(self.table_files);
        let (entity_idx, entity_by_name) = self.correlate_entities(domain, &file_to_tables);
        let trans_by_method = self.correlate_state_machines(domain, &entity_idx);
        self.correlate_use_cases(domain, &entity_idx, &entity_by_name, &trans_by_method);
    }

    fn correlate_entities(
        &mut self,
        domain: &DomainModel,
        file_to_tables: &BTreeMap<String, Vec<String>>,
    ) -> (BTreeMap<String, usize>, BTreeMap<String, usize>) {
        let mut entity_idx = BTreeMap::new();
        let mut entity_by_name = BTreeMap::new();
        for ent in &domain.entities {
            let eidx = self.out.ensure_node(
                &format!("entity:{}", ent.id),
                ImpactNodeKind::Entity,
                ent.name.clone(),
                Some(ent.file.clone()),
                Some(ent.line),
            );
            entity_idx.insert(ent.id.clone(), eidx);
            entity_by_name.insert(ent.name.clone(), eidx);
            if ent.file.is_empty() {
                continue;
            }
            let ev = Some(ImpactEvidence {
                file: ent.file.clone(),
                line: Some(ent.line),
                detail: format!("entity {}", ent.name),
                project: None,
            });
            let fidx = self.out.ensure_node(
                &file_id(&ent.file),
                ImpactNodeKind::File,
                ent.file.clone(),
                Some(ent.file.clone()),
                None,
            );
            self.out.add_edge(
                eidx,
                fidx,
                ImpactEdgeRelation::MapsEntity,
                EdgeProvenance::OrmMapping,
                ev.clone(),
            );
            for tkey in file_to_tables.get(&ent.file).into_iter().flatten() {
                if let Some(tid) = self.out.node_index(&format!("table:{tkey}")) {
                    self.out.add_edge(
                        eidx,
                        tid,
                        ImpactEdgeRelation::MapsEntity,
                        EdgeProvenance::OrmMapping,
                        ev.clone(),
                    );
                }
            }
        }
        (entity_idx, entity_by_name)
    }

    fn correlate_state_machines(
        &mut self,
        domain: &DomainModel,
        entity_idx: &BTreeMap<String, usize>,
    ) -> BTreeMap<String, Vec<usize>> {
        let mut trans_by_method = BTreeMap::<String, Vec<usize>>::new();
        for sm in &domain.state_machines {
            let Some(&eidx) = entity_idx.get(&sm.entity) else {
                continue;
            };
            for tr in &sm.transitions {
                let tr_id = format!("state_transition:{}:{}->{}", sm.entity, tr.method, tr.to);
                let tr_idx = self.out.ensure_node(
                    &tr_id,
                    ImpactNodeKind::StateTransition,
                    format!("{} -> {}", tr.method, tr.to),
                    Some(tr.file.clone()),
                    Some(tr.line),
                );
                self.out.add_edge(
                    tr_idx,
                    eidx,
                    ImpactEdgeRelation::TransitionsState,
                    EdgeProvenance::EventChain,
                    Some(ImpactEvidence {
                        file: tr.file.clone(),
                        line: Some(tr.line),
                        detail: format!("state {} -> {}", sm.field, tr.to),
                        project: None,
                    }),
                );
                trans_by_method
                    .entry(tr.method.clone())
                    .or_default()
                    .push(tr_idx);
            }
        }
        trans_by_method
    }

    fn correlate_use_cases(
        &mut self,
        domain: &DomainModel,
        entity_idx: &BTreeMap<String, usize>,
        entity_by_name: &BTreeMap<String, usize>,
        trans_by_method: &BTreeMap<String, Vec<usize>>,
    ) {
        for uc in &domain.use_cases {
            let uidx = self.out.ensure_node(
                &format!("use_case:{}", uc.id),
                ImpactNodeKind::UseCase,
                uc.name.clone(),
                Some(uc.file.clone()),
                Some(uc.line),
            );
            if !uc.file.is_empty() {
                let fidx = self.out.ensure_node(
                    &file_id(&uc.file),
                    ImpactNodeKind::File,
                    uc.file.clone(),
                    Some(uc.file.clone()),
                    None,
                );
                self.out.add_edge(
                    uidx,
                    fidx,
                    ImpactEdgeRelation::InvokesUseCase,
                    EdgeProvenance::EventChain,
                    Some(ImpactEvidence {
                        file: uc.file.clone(),
                        line: Some(uc.line),
                        detail: format!("use_case {}", uc.name),
                        project: None,
                    }),
                );
            }
            for call in &uc.calls {
                let ev = Some(ImpactEvidence {
                    file: uc.file.clone(),
                    line: Some(uc.line),
                    detail: format!("calls {call}"),
                    project: None,
                });
                for &tr_idx in trans_by_method.get(call).into_iter().flatten() {
                    self.out.add_edge(
                        uidx,
                        tr_idx,
                        ImpactEdgeRelation::InvokesUseCase,
                        EdgeProvenance::EventChain,
                        ev.clone(),
                    );
                }
                if let Some((ent_name, _)) = call.split_once('.')
                    && let Some(&eidx) = entity_by_name
                        .get(ent_name)
                        .or_else(|| entity_idx.get(ent_name))
                {
                    self.out.add_edge(
                        uidx,
                        eidx,
                        ImpactEdgeRelation::InvokesUseCase,
                        EdgeProvenance::EventChain,
                        ev,
                    );
                }
            }
        }
    }
}

fn classify_table_provenance(ev: &ServiceEvidence) -> (EdgeProvenance, ImpactEdgeRelation) {
    let f = ev.file.to_ascii_lowercase();
    let d = ev.description.to_ascii_lowercase();
    let p = ev.pointer.to_ascii_lowercase();
    if f.ends_with(".sql")
        || p.contains("create table")
        || p.contains("alter table")
        || d.contains("ddl")
        || d.contains("sql")
    {
        (EdgeProvenance::SqlDdl, ImpactEdgeRelation::DefinesSchema)
    } else {
        (EdgeProvenance::OrmMapping, ImpactEdgeRelation::MapsEntity)
    }
}

fn db_object_kind_name(kind: DbObjectKind) -> &'static str {
    match kind {
        DbObjectKind::View => "view",
        DbObjectKind::Index => "index",
        DbObjectKind::Procedure => "procedure",
        DbObjectKind::Function => "function",
        DbObjectKind::Trigger => "trigger",
    }
}

fn access_evidence(ev: &ServiceEvidence, mode_tag: &str) -> ImpactEvidence {
    let mut iev = evidence_from_service(ev);
    if iev.detail.is_empty() {
        iev.detail = format!("access_mode={mode_tag}");
    } else {
        iev.detail = format!("access_mode={mode_tag}; {}", iev.detail);
    }
    iev
}

fn invert_table_files(
    table_files: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::<String, Vec<String>>::new();
    for (tkey, files) in table_files {
        for f in files {
            out.entry(f.clone()).or_default().push(tkey.clone());
        }
    }
    out
}
