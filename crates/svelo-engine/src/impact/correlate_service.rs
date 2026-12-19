//! Service ↔ Contract (OpenAPI, GraphQL, ODCS, Apache Ossie) ↔ Event correlation (ADR 0028, Ticket 04).
use crate::api_contracts::{ApiContract, ApiContractReport};
use crate::domain_chain::{Chain, ChainStart, chains};
use crate::impact::graph_builder::{ImpactGraph, evidence_from_service, file_id, table_key};
use crate::impact::target::canonical_endpoint_id;
use std::collections::BTreeSet;
use svelo_core::domain_model::DomainModel;
use svelo_core::{
    DataContract, EdgeProvenance, ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind,
    ImpactLayer, ImpactNodeKind, SemanticModel, ServiceDependencyKind, ServiceRoute,
    ServiceTopology, UiFlow, normalize_path_pattern,
};
use svelo_services::GraphqlReport;

/// Optional inputs consumed by the Service/Contract/Event correlator.
#[derive(Debug, Default)]
pub struct ServiceContractInput<'a> {
    pub services: Option<&'a ServiceTopology>,
    pub domain: Option<&'a DomainModel>,
    pub ui_flow: Option<&'a UiFlow>,
    pub contracts: Option<&'a ApiContractReport>,
    pub graphql: Option<&'a GraphqlReport>,
}

/// Correlates services, HTTP routes, OpenAPI/GraphQL contracts, ADR 0027 ODCS
/// data contracts & Apache Ossie semantic models, and domain/integration events.
pub fn correlate_service_contract_event(out: &mut ImpactGraph, input: &ServiceContractInput<'_>) {
    if let Some(topo) = input.services {
        let mut sc = ServiceContractCorrelator { out };
        sc.correlate_topology(topo);
        sc.correlate_odcs(topo);
        sc.correlate_ossie(topo);
    }
    if let Some(api) = input.contracts {
        let mut sc = ServiceContractCorrelator { out };
        sc.correlate_api_contracts(api);
    }
    let gql = input
        .graphql
        .or_else(|| input.contracts.and_then(|c| c.graphql.as_ref()));
    if let Some(gql) = gql {
        let mut sc = ServiceContractCorrelator { out };
        sc.correlate_graphql(gql);
    }
    let mut ev = EventCorrelator { out };
    ev.correlate_events_and_chains(input.domain, input.ui_flow);
}

struct ServiceContractCorrelator<'a> {
    out: &'a mut ImpactGraph,
}

impl ServiceContractCorrelator<'_> {
    fn correlate_topology(&mut self, topo: &ServiceTopology) {
        let known: BTreeSet<&str> = topo.services.iter().map(|s| s.id.as_str()).collect();
        for svc in &topo.services {
            let file = (!svc.compose_file.is_empty()).then(|| svc.compose_file.clone());
            self.out.ensure_node(
                &format!("service:{}", svc.id),
                ImpactNodeKind::Service,
                svc.name.clone(),
                file,
                None,
            );
        }
        self.correlate_dependencies(topo, &known);
        for route in &topo.routes {
            self.correlate_route(route, &known);
        }
        if !topo.complete {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::PartialExtractor,
                node_id: None,
                layer: Some(ImpactLayer::Service),
                file: None,
                line: None,
                message:
                    "Service topology extraction was incomplete; some service links may be absent."
                        .into(),
                project: None,
            });
        }
    }

    fn correlate_dependencies(&mut self, topo: &ServiceTopology, known: &BTreeSet<&str>) {
        for dep in &topo.dependencies {
            let from = self.out.ensure_node(
                &format!("service:{}", dep.from),
                ImpactNodeKind::Service,
                dep.from.clone(),
                None,
                None,
            );
            let to = self.out.ensure_node(
                &format!("service:{}", dep.to),
                ImpactNodeKind::Service,
                dep.to.clone(),
                None,
                None,
            );
            let prov = if dep.kind == ServiceDependencyKind::Event {
                EdgeProvenance::EventChain
            } else {
                EdgeProvenance::ServiceConfig
            };
            if dep.evidence.is_empty() {
                let fallback = Some(ImpactEvidence {
                    file: topo.compose_files.first().cloned().unwrap_or_default(),
                    line: None,
                    detail: format!("{} -> {}", dep.from, dep.to),
                    project: None,
                });
                self.out
                    .add_edge(from, to, ImpactEdgeRelation::CallsService, prov, fallback);
            } else {
                for ev in &dep.evidence {
                    self.out.add_edge(
                        from,
                        to,
                        ImpactEdgeRelation::CallsService,
                        prov,
                        Some(evidence_from_service(ev)),
                    );
                }
            }
            if !known.contains(dep.to.as_str()) {
                self.out.add_gap(ImpactGap {
                    kind: ImpactGapKind::ExternalService,
                    node_id: Some(format!("service:{}", dep.to)),
                    layer: Some(ImpactLayer::Service),
                    file: dep.evidence.first().map(|e| e.file.clone()),
                    line: dep.evidence.first().and_then(|e| e.line),
                    message: format!(
                        "Service dependency `{}` lies outside discovered services.",
                        dep.to
                    ),
                    project: None,
                });
            }
        }
    }

    fn correlate_route(&mut self, route: &ServiceRoute, known: &BTreeSet<&str>) {
        let ep_id = canonical_endpoint_id(&route.method, &route.path);
        let label = format!(
            "{} {}",
            route.method.to_ascii_uppercase(),
            normalize_path_pattern(&route.path)
        );
        let ep_idx = self.out.ensure_node(
            &ep_id,
            ImpactNodeKind::Endpoint,
            label,
            Some(route.file.clone()),
            Some(route.line),
        );
        let svc_idx = self.out.ensure_node(
            &format!("service:{}", route.service),
            ImpactNodeKind::Service,
            route.service.clone(),
            None,
            None,
        );
        let ev = Some(ImpactEvidence {
            file: route.file.clone(),
            line: Some(route.line),
            detail: format!("{} {}", route.method, route.path),
            project: None,
        });
        self.out.add_edge(
            ep_idx,
            svc_idx,
            ImpactEdgeRelation::HandlesEndpoint,
            EdgeProvenance::ServiceRoute,
            ev.clone(),
        );
        if !route.file.is_empty() {
            let fidx = self.out.ensure_node(
                &file_id(&route.file),
                ImpactNodeKind::File,
                route.file.clone(),
                Some(route.file.clone()),
                None,
            );
            self.out.add_edge(
                ep_idx,
                fidx,
                ImpactEdgeRelation::HandlesEndpoint,
                EdgeProvenance::ServiceRoute,
                ev,
            );
        }
        self.correlate_route_steps(route, ep_idx, svc_idx, known);
    }

    fn correlate_route_steps(
        &mut self,
        route: &ServiceRoute,
        ep_idx: usize,
        svc_idx: usize,
        known: &BTreeSet<&str>,
    ) {
        for step in &route.steps {
            let step_ev = Some(ImpactEvidence {
                file: route.file.clone(),
                line: Some(step.line),
                detail: format!("calls {} {} on {}", step.method, step.path, step.to),
                project: None,
            });
            let target_ep_id = canonical_endpoint_id(&step.method, &step.path);
            let target_ep = self.out.ensure_node(
                &target_ep_id,
                ImpactNodeKind::Endpoint,
                format!(
                    "{} {}",
                    step.method.to_ascii_uppercase(),
                    normalize_path_pattern(&step.path)
                ),
                None,
                None,
            );
            self.out.add_edge(
                ep_idx,
                target_ep,
                ImpactEdgeRelation::CallsService,
                EdgeProvenance::ServiceRoute,
                step_ev.clone(),
            );
            self.out.add_edge(
                svc_idx,
                target_ep,
                ImpactEdgeRelation::CallsService,
                EdgeProvenance::ServiceRoute,
                step_ev.clone(),
            );
            if let Some(fidx) = (!route.file.is_empty())
                .then(|| self.out.node_index(&file_id(&route.file)))
                .flatten()
            {
                self.out.add_edge(
                    fidx,
                    target_ep,
                    ImpactEdgeRelation::CallsService,
                    EdgeProvenance::ServiceRoute,
                    step_ev.clone(),
                );
            }
            let target_svc = self.out.ensure_node(
                &format!("service:{}", step.to),
                ImpactNodeKind::Service,
                step.to.clone(),
                None,
                None,
            );
            self.out.add_edge(
                svc_idx,
                target_svc,
                ImpactEdgeRelation::CallsService,
                EdgeProvenance::ServiceRoute,
                step_ev,
            );
            if !known.contains(step.to.as_str()) {
                self.out.add_gap(ImpactGap {
                    kind: ImpactGapKind::ExternalService,
                    node_id: Some(format!("service:{}", step.to)),
                    layer: Some(ImpactLayer::Service),
                    file: Some(route.file.clone()),
                    line: Some(step.line),
                    message: format!("Route step targets external service `{}`.", step.to),
                    project: None,
                });
            }
        }
    }

    fn correlate_odcs(&mut self, topo: &ServiceTopology) {
        for c in &topo.data_contracts.contracts {
            self.correlate_one_odcs(c);
        }
        for diag in &topo.data_contracts.diagnostics {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::PartialExtractor,
                node_id: None,
                layer: Some(ImpactLayer::Contract),
                file: (!diag.file.is_empty()).then(|| diag.file.clone()),
                line: None,
                message: diag.message.clone(),
                project: None,
            });
        }
    }

    fn correlate_one_odcs(&mut self, c: &DataContract) {
        let line = u32::try_from(c.line).ok();
        let cid = self.out.ensure_node(
            &format!("data_contract:{}", c.id),
            ImpactNodeKind::DataContract,
            c.name.clone(),
            Some(c.file.clone()),
            line,
        );
        if !c.status.is_empty() {
            self.out.set_metadata(cid, "status", c.status.clone());
        }
        if !c.version.is_empty() {
            self.out.set_metadata(cid, "version", c.version.clone());
        }
        let base_ev = Some(ImpactEvidence {
            file: c.file.clone(),
            line,
            detail: format!("ODCS {}", c.id),
            project: None,
        });
        if let Some(svc) = &c.service {
            let sidx = self.out.ensure_node(
                &format!("service:{svc}"),
                ImpactNodeKind::Service,
                svc.clone(),
                None,
                None,
            );
            self.out.add_edge(
                cid,
                sidx,
                ImpactEdgeRelation::ExposesContract,
                EdgeProvenance::OdcsContract,
                base_ev.clone(),
            );
        }
        for obj in &c.objects {
            self.correlate_odcs_object(c, cid, obj);
        }
    }

    fn correlate_odcs_object(
        &mut self,
        c: &DataContract,
        cid: usize,
        obj: &svelo_core::DataContractObject,
    ) {
        let tname = obj.physical_name.as_deref().unwrap_or(&obj.name);
        let tkey = table_key(obj.schema.as_deref(), tname);
        let obj_ev = Some(ImpactEvidence {
            file: c.file.clone(),
            line: u32::try_from(obj.line).ok(),
            detail: format!("ODCS schema {}", obj.name),
            project: None,
        });
        let tid = self.out.ensure_node(
            &format!("table:{tkey}"),
            ImpactNodeKind::Table,
            tkey.clone(),
            None,
            None,
        );
        self.out.add_edge(
            cid,
            tid,
            ImpactEdgeRelation::ExposesContract,
            EdgeProvenance::OdcsContract,
            obj_ev.clone(),
        );
        for prop in &obj.properties {
            let ckey = format!("{tkey}.{}", prop.name.to_ascii_lowercase());
            let col_id = self.out.ensure_node(
                &format!("column:{ckey}"),
                ImpactNodeKind::Column,
                ckey,
                Some(c.file.clone()),
                u32::try_from(prop.line).ok(),
            );
            self.out.add_edge(
                cid,
                col_id,
                ImpactEdgeRelation::ExposesContract,
                EdgeProvenance::OdcsContract,
                obj_ev.clone(),
            );
        }
        for w in &obj.writers {
            self.link_service(
                cid,
                w,
                ImpactEdgeRelation::Writes,
                EdgeProvenance::OdcsContract,
                &obj_ev,
            );
        }
        for cons in &obj.consumers {
            let cidx = self.out.ensure_node(
                &format!("service:{cons}"),
                ImpactNodeKind::Service,
                cons.clone(),
                None,
                None,
            );
            self.out.add_edge(
                cidx,
                cid,
                ImpactEdgeRelation::ConsumesContract,
                EdgeProvenance::OdcsContract,
                obj_ev.clone(),
            );
        }
    }

    fn link_service(
        &mut self,
        from: usize,
        svc: &str,
        rel: ImpactEdgeRelation,
        prov: EdgeProvenance,
        ev: &Option<ImpactEvidence>,
    ) {
        let sidx = self.out.ensure_node(
            &format!("service:{svc}"),
            ImpactNodeKind::Service,
            svc.to_string(),
            None,
            None,
        );
        self.out.add_edge(from, sidx, rel, prov, ev.clone());
    }

    fn correlate_ossie(&mut self, topo: &ServiceTopology) {
        for model in &topo.semantic_models.models {
            self.correlate_one_ossie(model);
        }
        for diag in &topo.semantic_models.diagnostics {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::PartialExtractor,
                node_id: None,
                layer: Some(ImpactLayer::Contract),
                file: (!diag.file.is_empty()).then(|| diag.file.clone()),
                line: None,
                message: diag.message.clone(),
                project: None,
            });
        }
    }

    fn correlate_one_ossie(&mut self, model: &SemanticModel) {
        let svc_idx = model.service.as_ref().map(|svc| {
            self.out.ensure_node(
                &format!("service:{svc}"),
                ImpactNodeKind::Service,
                svc.clone(),
                None,
                None,
            )
        });
        for ds in &model.datasets {
            self.correlate_ossie_dataset(model, ds, svc_idx);
        }
        self.correlate_ossie_relationships(model);
    }

    fn correlate_ossie_dataset(
        &mut self,
        model: &SemanticModel,
        ds: &svelo_core::SemanticDataset,
        svc_idx: Option<usize>,
    ) {
        let qualified = format!("{}.{}", model.name, ds.name);
        let line = u32::try_from(ds.line).ok();
        let dsid = self.out.ensure_node(
            &format!("semantic_dataset:{qualified}"),
            ImpactNodeKind::SemanticDataset,
            qualified.clone(),
            Some(model.file.clone()),
            line,
        );
        let ev = Some(ImpactEvidence {
            file: model.file.clone(),
            line,
            detail: format!("Ossie dataset {qualified}"),
            project: None,
        });
        let tkey = table_key(ds.schema.as_deref(), &ds.table);
        let tid = self.out.ensure_node(
            &format!("table:{tkey}"),
            ImpactNodeKind::Table,
            tkey.clone(),
            None,
            None,
        );
        self.out.add_edge(
            dsid,
            tid,
            ImpactEdgeRelation::Reads,
            EdgeProvenance::SemanticModel,
            ev.clone(),
        );
        for f in &ds.fields {
            let ckey = format!("{tkey}.{}", f.name.to_ascii_lowercase());
            let col_id = self.out.ensure_node(
                &format!("column:{ckey}"),
                ImpactNodeKind::Column,
                ckey,
                Some(model.file.clone()),
                u32::try_from(f.line).ok(),
            );
            self.out.add_edge(
                dsid,
                col_id,
                ImpactEdgeRelation::Reads,
                EdgeProvenance::SemanticModel,
                ev.clone(),
            );
        }
        for cid_str in &ds.matched_contracts {
            let cid = self.out.ensure_node(
                &format!("data_contract:{cid_str}"),
                ImpactNodeKind::DataContract,
                cid_str.clone(),
                None,
                None,
            );
            self.out.add_edge(
                dsid,
                cid,
                ImpactEdgeRelation::ConsumesContract,
                EdgeProvenance::SemanticModel,
                ev.clone(),
            );
        }
        if let Some(sidx) = svc_idx {
            self.out.add_edge(
                sidx,
                dsid,
                ImpactEdgeRelation::ConsumesContract,
                EdgeProvenance::SemanticModel,
                ev,
            );
        }
    }

    fn correlate_ossie_relationships(&mut self, model: &SemanticModel) {
        for rel in &model.relationships {
            let left = self.out.ensure_node(
                &format!("semantic_dataset:{}.{}", model.name, rel.left_dataset),
                ImpactNodeKind::SemanticDataset,
                format!("{}.{}", model.name, rel.left_dataset),
                Some(model.file.clone()),
                u32::try_from(rel.line).ok(),
            );
            let right = self.out.ensure_node(
                &format!("semantic_dataset:{}.{}", model.name, rel.right_dataset),
                ImpactNodeKind::SemanticDataset,
                format!("{}.{}", model.name, rel.right_dataset),
                Some(model.file.clone()),
                u32::try_from(rel.line).ok(),
            );
            self.out.add_edge(
                left,
                right,
                ImpactEdgeRelation::Reads,
                EdgeProvenance::SemanticModel,
                Some(ImpactEvidence {
                    file: model.file.clone(),
                    line: u32::try_from(rel.line).ok(),
                    detail: format!("relationship {}", rel.name),
                    project: None,
                }),
            );
        }
    }

    fn correlate_api_contracts(&mut self, api: &ApiContractReport) {
        for c in &api.contracts {
            self.correlate_one_api_contract(c);
        }
    }

    fn correlate_one_api_contract(&mut self, c: &ApiContract) {
        let cid = self.out.ensure_node(
            &format!("api_contract:{}", c.provider),
            ImpactNodeKind::ApiContract,
            c.provider.clone(),
            Some(c.source_path.clone()),
            None,
        );
        let sidx = self.out.ensure_node(
            &format!("service:{}", c.provider),
            ImpactNodeKind::Service,
            c.provider.clone(),
            None,
            None,
        );
        let base_ev = Some(ImpactEvidence {
            file: c.source_path.clone(),
            line: None,
            detail: format!("OpenAPI {}", c.openapi),
            project: None,
        });
        self.out.add_edge(
            cid,
            sidx,
            ImpactEdgeRelation::ExposesContract,
            EdgeProvenance::ApiContract,
            base_ev.clone(),
        );
        if c.source_status == "changed_since_import" || c.usage_status == "changed_since_import" {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::StaleEvidence,
                node_id: Some(format!("api_contract:{}", c.provider)),
                layer: Some(ImpactLayer::Contract),
                file: Some(c.source_path.clone()),
                line: None,
                message: format!(
                    "OpenAPI contract for `{}` changed since import.",
                    c.provider
                ),
                project: None,
            });
        }
        if !c.mapped_service {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::ExternalService,
                node_id: Some(format!("service:{}", c.provider)),
                layer: Some(ImpactLayer::Contract),
                file: Some(c.source_path.clone()),
                line: None,
                message: format!(
                    "OpenAPI provider `{}` is not mapped to a discovered service.",
                    c.provider
                ),
                project: None,
            });
        }
        self.correlate_api_operations_and_usages(c, cid, &base_ev);
    }

    fn correlate_api_operations_and_usages(
        &mut self,
        c: &ApiContract,
        cid: usize,
        base_ev: &Option<ImpactEvidence>,
    ) {
        for op in &c.operations {
            let op_node = self.out.ensure_node(
                &format!("api_contract:{}:{}", c.provider, op.id),
                ImpactNodeKind::ApiContract,
                op.id.clone(),
                Some(c.source_path.clone()),
                None,
            );
            self.out.add_edge(
                op_node,
                cid,
                ImpactEdgeRelation::ExposesContract,
                EdgeProvenance::ApiContract,
                base_ev.clone(),
            );
            if let Some((m, p)) = op.id.split_once(' ') {
                let ep_idx = self.out.ensure_node(
                    &canonical_endpoint_id(m, p),
                    ImpactNodeKind::Endpoint,
                    format!("{} {}", m.to_ascii_uppercase(), normalize_path_pattern(p)),
                    None,
                    None,
                );
                self.out.add_edge(
                    op_node,
                    ep_idx,
                    ImpactEdgeRelation::ExposesContract,
                    EdgeProvenance::ApiContract,
                    base_ev.clone(),
                );
            }
        }
        for u in &c.usages {
            let cons = self.out.ensure_node(
                &format!("service:{}", u.consumer),
                ImpactNodeKind::Service,
                u.consumer.clone(),
                None,
                None,
            );
            let op_node = self.out.ensure_node(
                &format!("api_contract:{}:{}", c.provider, u.operation),
                ImpactNodeKind::ApiContract,
                u.operation.clone(),
                c.usage_path.clone(),
                None,
            );
            self.out.add_edge(
                cons,
                op_node,
                ImpactEdgeRelation::ConsumesContract,
                EdgeProvenance::ApiContract,
                base_ev.clone(),
            );
            if !u.mapped_service {
                self.out.add_gap(ImpactGap {
                    kind: ImpactGapKind::ExternalService,
                    node_id: Some(format!("service:{}", u.consumer)),
                    layer: Some(ImpactLayer::Contract),
                    file: c.usage_path.clone(),
                    line: None,
                    message: format!(
                        "OpenAPI consumer `{}` is not mapped to a discovered service.",
                        u.consumer
                    ),
                    project: None,
                });
            }
        }
    }

    fn correlate_graphql(&mut self, gql: &GraphqlReport) {
        for schema in &gql.schemas {
            let prov = schema.provider.as_deref().unwrap_or("graphql");
            let file = schema.files.first().cloned();
            let gid = self.out.ensure_node(
                &format!("api_contract:graphql:{prov}"),
                ImpactNodeKind::ApiContract,
                format!("graphql:{prov}"),
                file.clone(),
                None,
            );
            if let Some(svc) = &schema.provider {
                let sidx = self.out.ensure_node(
                    &format!("service:{svc}"),
                    ImpactNodeKind::Service,
                    svc.clone(),
                    None,
                    None,
                );
                self.out.add_edge(
                    gid,
                    sidx,
                    ImpactEdgeRelation::ExposesContract,
                    EdgeProvenance::GraphqlContract,
                    None,
                );
            }
            for coord in &schema.operations {
                let op_idx = self.out.ensure_node(
                    &format!("graphql_operation:{prov}:{coord}"),
                    ImpactNodeKind::GraphqlOperation,
                    coord.clone(),
                    file.clone(),
                    None,
                );
                self.out.add_edge(
                    op_idx,
                    gid,
                    ImpactEdgeRelation::ExposesContract,
                    EdgeProvenance::GraphqlContract,
                    None,
                );
            }
        }
        self.correlate_graphql_links(gql);
    }

    fn correlate_graphql_links(&mut self, gql: &GraphqlReport) {
        for link in &gql.links {
            let cons = self.out.ensure_node(
                &format!("service:{}", link.consumer),
                ImpactNodeKind::Service,
                link.consumer.clone(),
                None,
                None,
            );
            let fidx = (!link.file.is_empty()).then(|| {
                self.out.ensure_node(
                    &file_id(&link.file),
                    ImpactNodeKind::File,
                    link.file.clone(),
                    Some(link.file.clone()),
                    None,
                )
            });
            let ev = Some(ImpactEvidence {
                file: link.file.clone(),
                line: link.line,
                detail: link.operation.clone(),
                project: None,
            });
            for rf in &link.root_fields {
                let coord = gql
                    .schemas
                    .iter()
                    .find(|s| s.provider.as_deref() == Some(link.provider.as_str()))
                    .and_then(|s| {
                        s.operations
                            .iter()
                            .find(|o| o.ends_with(&format!(".{rf}")) || *o == rf)
                    })
                    .cloned()
                    .unwrap_or_else(|| rf.clone());
                let op_idx = self.out.ensure_node(
                    &format!("graphql_operation:{}:{coord}", link.provider),
                    ImpactNodeKind::GraphqlOperation,
                    coord,
                    None,
                    None,
                );
                self.out.add_edge(
                    cons,
                    op_idx,
                    ImpactEdgeRelation::ConsumesContract,
                    EdgeProvenance::GraphqlContract,
                    ev.clone(),
                );
                if let Some(fi) = fidx {
                    self.out.add_edge(
                        fi,
                        op_idx,
                        ImpactEdgeRelation::ConsumesContract,
                        EdgeProvenance::GraphqlContract,
                        ev.clone(),
                    );
                }
            }
        }
        if gql.status == "partial" || !gql.unresolved.is_empty() {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::PartialExtractor,
                node_id: None,
                layer: Some(ImpactLayer::Contract),
                file: gql.unresolved.first().map(|u| u.file.clone()),
                line: gql.unresolved.first().and_then(|u| u.line),
                message: format!(
                    "GraphQL contract analysis is partial ({} unresolved operations).",
                    gql.unresolved.len()
                ),
                project: None,
            });
        }
    }
}

struct EventCorrelator<'a> {
    out: &'a mut ImpactGraph,
}

impl EventCorrelator<'_> {
    fn correlate_events_and_chains(&mut self, domain: Option<&DomainModel>, flow: Option<&UiFlow>) {
        if let Some(domain) = domain {
            self.correlate_domain_events(domain);
            self.correlate_integration_events(domain);
            if !domain.complete {
                self.out.add_gap(ImpactGap {
                    kind: ImpactGapKind::PartialExtractor,
                    node_id: None,
                    layer: Some(ImpactLayer::Domain),
                    file: domain.diagnostics.first().map(|d| d.file.clone()),
                    line: domain.diagnostics.first().map(|d| d.line),
                    message: "Domain model extraction was incomplete; some transitions or events may be missing.".into(),
                    project: None,
                });
            }
        }
        if let (Some(flow), Some(domain)) = (flow, domain) {
            for chain in chains(flow, domain) {
                self.correlate_chain(&chain, flow);
            }
        } else if let Some(flow) = flow {
            self.correlate_handler_sites(flow);
        }
    }

    fn correlate_domain_events(&mut self, domain: &DomainModel) {
        for ev in &domain.events {
            let eidx = self.out.ensure_node(
                &format!("event:{}", ev.type_name),
                ImpactNodeKind::Event,
                ev.type_name.clone(),
                None,
                None,
            );
            for sm in &domain.state_machines {
                for tr in &sm.transitions {
                    if tr.events.iter().any(|e| e == &ev.type_name) {
                        let tr_id =
                            format!("state_transition:{}:{}->{}", sm.entity, tr.method, tr.to);
                        let tr_idx = self.out.ensure_node(
                            &tr_id,
                            ImpactNodeKind::StateTransition,
                            format!("{} -> {}", tr.method, tr.to),
                            Some(tr.file.clone()),
                            Some(tr.line),
                        );
                        self.out.add_edge(
                            eidx,
                            tr_idx,
                            ImpactEdgeRelation::RaisesEvent,
                            EdgeProvenance::EventChain,
                            Some(ImpactEvidence {
                                file: tr.file.clone(),
                                line: Some(tr.line),
                                detail: format!("raises {}", ev.type_name),
                                project: None,
                            }),
                        );
                    }
                }
            }
            for site in domain.event_handler_sites(&ev.type_name) {
                let fidx = self.out.ensure_node(
                    &file_id(&site.file),
                    ImpactNodeKind::File,
                    site.file.clone(),
                    Some(site.file.clone()),
                    None,
                );
                self.out.add_edge(
                    fidx,
                    eidx,
                    ImpactEdgeRelation::HandlesEvent,
                    EdgeProvenance::EventChain,
                    Some(ImpactEvidence {
                        file: site.file.clone(),
                        line: Some(site.line),
                        detail: format!("handles {} via {}", ev.type_name, site.handler),
                        project: None,
                    }),
                );
            }
        }
    }

    fn correlate_integration_events(&mut self, domain: &DomainModel) {
        for ie in &domain.integration_events {
            let eidx = self.out.ensure_node(
                &format!("event:{}", ie.type_name),
                ImpactNodeKind::Event,
                ie.type_name.clone(),
                ie.published_by.first().map(|p| p.file.clone()),
                ie.published_by.first().map(|p| p.line),
            );
            for p in &ie.published_by {
                let ev = Some(ImpactEvidence {
                    file: p.file.clone(),
                    line: Some(p.line),
                    detail: format!("publishes {} in {}", ie.type_name, p.by),
                    project: None,
                });
                if !p.file.is_empty() {
                    let fidx = self.out.ensure_node(
                        &file_id(&p.file),
                        ImpactNodeKind::File,
                        p.file.clone(),
                        Some(p.file.clone()),
                        None,
                    );
                    self.out.add_edge(
                        eidx,
                        fidx,
                        ImpactEdgeRelation::PublishesEvent,
                        EdgeProvenance::EventChain,
                        ev.clone(),
                    );
                }
                if !p.service.is_empty() {
                    let sidx = self.out.ensure_node(
                        &format!("service:{}", p.service),
                        ImpactNodeKind::Service,
                        p.service.clone(),
                        None,
                        None,
                    );
                    self.out.add_edge(
                        eidx,
                        sidx,
                        ImpactEdgeRelation::PublishesEvent,
                        EdgeProvenance::EventChain,
                        ev,
                    );
                }
            }
        }
        self.correlate_message_handlers(domain);
    }

    fn correlate_message_handlers(&mut self, domain: &DomainModel) {
        for mh in &domain.message_handlers {
            let eidx = self.out.ensure_node(
                &format!("event:{}", mh.message),
                ImpactNodeKind::Event,
                mh.message.clone(),
                None,
                None,
            );
            let ev = Some(ImpactEvidence {
                file: mh.file.clone(),
                line: Some(mh.line),
                detail: format!("handler {}", mh.id),
                project: None,
            });
            if !mh.file.is_empty() {
                let fidx = self.out.ensure_node(
                    &file_id(&mh.file),
                    ImpactNodeKind::File,
                    mh.file.clone(),
                    Some(mh.file.clone()),
                    None,
                );
                self.out.add_edge(
                    fidx,
                    eidx,
                    ImpactEdgeRelation::HandlesEvent,
                    EdgeProvenance::EventChain,
                    ev.clone(),
                );
            }
            if !mh.service.is_empty() {
                let sidx = self.out.ensure_node(
                    &format!("service:{}", mh.service),
                    ImpactNodeKind::Service,
                    mh.service.clone(),
                    None,
                    None,
                );
                self.out.add_edge(
                    sidx,
                    eidx,
                    ImpactEdgeRelation::HandlesEvent,
                    EdgeProvenance::EventChain,
                    ev,
                );
            }
        }
    }

    fn correlate_handler_sites(&mut self, flow: &UiFlow) {
        for ep in &flow.endpoints {
            let ep_id = canonical_endpoint_id(&ep.method, &ep.path);
            let ep_idx = self.out.ensure_node(
                &ep_id,
                ImpactNodeKind::Endpoint,
                format!(
                    "{} {}",
                    ep.method.to_ascii_uppercase(),
                    normalize_path_pattern(&ep.path)
                ),
                Some(ep.file.clone()),
                Some(ep.line),
            );
            let ev = Some(ImpactEvidence {
                file: ep.file.clone(),
                line: Some(ep.line),
                detail: ep
                    .handler
                    .clone()
                    .unwrap_or_else(|| format!("{} {}", ep.method, ep.path)),
                project: None,
            });
            if !ep.file.is_empty() {
                let fidx = self.out.ensure_node(
                    &file_id(&ep.file),
                    ImpactNodeKind::File,
                    ep.file.clone(),
                    Some(ep.file.clone()),
                    None,
                );
                self.out.add_edge(
                    ep_idx,
                    fidx,
                    ImpactEdgeRelation::HandlesEndpoint,
                    EdgeProvenance::ServiceRoute,
                    ev,
                );
            }
            if let Some(site) = flow.handler_site(ep) {
                let fidx = self.out.ensure_node(
                    &file_id(&site.file),
                    ImpactNodeKind::File,
                    site.file.clone(),
                    Some(site.file.clone()),
                    None,
                );
                self.out.add_edge(
                    ep_idx,
                    fidx,
                    ImpactEdgeRelation::HandlesEndpoint,
                    EdgeProvenance::ServiceRoute,
                    Some(ImpactEvidence {
                        file: site.file.clone(),
                        line: Some(site.line),
                        detail: format!("handler {}", site.handler),
                        project: None,
                    }),
                );
            }
        }
    }

    fn chain_start_node(&mut self, start: &ChainStart<'_>, flow: &UiFlow) -> usize {
        match *start {
            ChainStart::Endpoint { endpoint, .. } => {
                let ep_id = canonical_endpoint_id(&endpoint.method, &endpoint.path);
                let ep_idx = self.out.ensure_node(
                    &ep_id,
                    ImpactNodeKind::Endpoint,
                    format!(
                        "{} {}",
                        endpoint.method.to_ascii_uppercase(),
                        normalize_path_pattern(&endpoint.path)
                    ),
                    Some(endpoint.file.clone()),
                    Some(endpoint.line),
                );
                if let Some(site) = flow.handler_site(endpoint) {
                    let fidx = self.out.ensure_node(
                        &file_id(&site.file),
                        ImpactNodeKind::File,
                        site.file.clone(),
                        Some(site.file.clone()),
                        None,
                    );
                    self.out.add_edge(
                        ep_idx,
                        fidx,
                        ImpactEdgeRelation::HandlesEndpoint,
                        EdgeProvenance::ServiceRoute,
                        Some(ImpactEvidence {
                            file: site.file.clone(),
                            line: Some(site.line),
                            detail: format!("handler {}", site.handler),
                            project: None,
                        }),
                    );
                }
                ep_idx
            }
            ChainStart::Message { message_handler } => self.out.ensure_node(
                &format!("event:{}", message_handler.message),
                ImpactNodeKind::Event,
                message_handler.message.clone(),
                Some(message_handler.file.clone()),
                Some(message_handler.line),
            ),
        }
    }

    fn correlate_chain(&mut self, chain: &Chain<'_>, flow: &UiFlow) {
        let start_idx = self.chain_start_node(&chain.start, flow);
        for uc in &chain.use_cases {
            let uidx = self.out.ensure_node(
                &format!("use_case:{}", uc.id),
                ImpactNodeKind::UseCase,
                uc.name.clone(),
                Some(uc.file.clone()),
                Some(uc.line),
            );
            let ev = Some(ImpactEvidence {
                file: uc.file.clone(),
                line: Some(uc.line),
                detail: format!("chain -> {}", uc.name),
                project: None,
            });
            match chain.start {
                ChainStart::Endpoint { .. } => {
                    self.out.add_edge(
                        start_idx,
                        uidx,
                        ImpactEdgeRelation::InvokesUseCase,
                        EdgeProvenance::EventChain,
                        ev,
                    );
                }
                ChainStart::Message { .. } => {
                    self.out.add_edge(
                        uidx,
                        start_idx,
                        ImpactEdgeRelation::HandlesEvent,
                        EdgeProvenance::EventChain,
                        ev,
                    );
                }
            }
        }
        for next in &chain.continues {
            self.correlate_chain(next, flow);
        }
    }
}
