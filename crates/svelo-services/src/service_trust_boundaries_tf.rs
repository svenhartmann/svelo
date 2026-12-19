//! Static Terraform trust-boundary and datastore-exposure extraction (ADR 0033).
//!
//! Reads only literal HCL attributes and same-module resource references;
//! `var.*`, `local.*`, `module.*`, `data.*` and computed expressions are never
//! evaluated and produce explicit `UnknownExposure` + diagnostic.

use std::collections::{BTreeMap, BTreeSet};

use hcl_edit::Span;
use hcl_edit::expr::Expression;
use hcl_edit::structure::{Attribute, Body};
use hcl_edit::visit::Visit;
use svelo_core::{ServiceEvidence, ServiceTopology};
use svelo_terraform::hcl::{References, attr, block, literal};
use svelo_terraform::module::Resource;

use super::service_trust_boundaries::{ExposureSignal, SignalKind, is_proxy_image, record_gap};

const AZURE_STORES: &[&str] = &[
    "azurerm_postgresql_flexible_server",
    "azurerm_postgresql_server",
    "azurerm_mysql_flexible_server",
    "azurerm_mssql_server",
    "azurerm_mssql_managed_instance",
    "azurerm_mariadb_server",
    "azurerm_cosmosdb_account",
    "azurerm_redis_cache",
    "azurerm_oracle_autonomous_database",
    "azurerm_oracle_cloud_vm_cluster",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoolLit {
    True,
    False,
    NonLiteral,
}

#[derive(Clone)]
enum SgState {
    Public(ServiceEvidence),
    Unknown(ServiceEvidence),
    Private(ServiceEvidence),
}

pub(super) fn collect_terraform_exposure(
    report: &mut ServiceTopology,
    resources: &[Resource],
    targets: &BTreeMap<String, (String, bool)>,
    workload_images: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Vec<ExposureSignal>> {
    let net = TfNetworkIndex::build(report, resources);
    let mut ctx = TfExposure {
        report,
        resources,
        targets,
        workload_images,
        net: &net,
        out: BTreeMap::new(),
    };
    ctx.run();
    let mut k8s = TfK8sExposure {
        report: ctx.report,
        resources,
        targets,
        workload_images,
        out: &mut ctx.out,
    };
    k8s.run();
    ctx.out
}

/// Pre-indexed module-level networking, LB, API Gateway, and IAM exposure signals.
struct TfNetworkIndex {
    sg_states: BTreeMap<String, SgState>,
    tg_to_lb: BTreeMap<String, ExposureSignal>,
    cloud_run_public: BTreeMap<String, ExposureSignal>,
    api_gw_targets: BTreeMap<String, Vec<ExposureSignal>>,
}

impl TfNetworkIndex {
    fn build(report: &mut ServiceTopology, resources: &[Resource]) -> Self {
        let sg_states = Self::security_group_states(report, resources);
        let lb_states = Self::load_balancer_states(report, resources);
        let tg_to_lb = Self::target_group_lbs(resources, &lb_states);
        let cloud_run_public = Self::cloud_run_iam_states(report, resources);
        let api_gw_targets = Self::api_gateway_targets(resources);
        Self {
            sg_states,
            tg_to_lb,
            cloud_run_public,
            api_gw_targets,
        }
    }

    fn security_group_states(
        report: &mut ServiceTopology,
        resources: &[Resource],
    ) -> BTreeMap<String, SgState> {
        let mut states = BTreeMap::new();
        for r in resources {
            if r.kind == "aws_security_group" {
                let mut sg_state = None;
                for ing in r.block.body.get_blocks("ingress") {
                    merge_sg_state(&mut sg_state, Self::inspect_cidrs(report, r, &ing.body));
                }
                if let Some(state) = sg_state {
                    states.insert(r.address.clone(), state);
                }
            } else if matches!(
                r.kind,
                "aws_security_group_rule" | "aws_vpc_security_group_ingress_rule"
            ) {
                Self::index_sg_rule(report, r, &mut states);
            }
        }
        states
    }

    fn index_sg_rule(
        report: &mut ServiceTopology,
        r: &Resource,
        states: &mut BTreeMap<String, SgState>,
    ) {
        let is_ingress = r.kind == "aws_vpc_security_group_ingress_rule"
            || attr(&r.block.body, "type").and_then(literal).as_deref() == Some("ingress");
        if !is_ingress {
            return;
        }
        let state = Self::inspect_cidrs(report, r, &r.block.body);
        if let Some(sg_expr) = attr(&r.block.body, "security_group_id") {
            for addr in referenced_addresses(r, sg_expr) {
                let mut merged = states.get(&addr).cloned();
                merge_sg_state(&mut merged, state.clone());
                if let Some(s) = merged {
                    states.insert(addr, s);
                }
            }
        }
    }

    fn inspect_cidrs(report: &mut ServiceTopology, r: &Resource, body: &Body) -> Option<SgState> {
        let mut state = None;
        for key in ["cidr_blocks", "ipv6_cidr_blocks", "cidr_ipv4", "cidr_ipv6"] {
            let Some(a) = body.get_attribute(key) else {
                continue;
            };
            let line = attr_key_line(r, a);
            merge_sg_state(
                &mut state,
                classify_cidr_expr(r, key, &a.value, line, report),
            );
        }
        state
    }

    fn load_balancer_states(
        report: &mut ServiceTopology,
        resources: &[Resource],
    ) -> BTreeMap<String, ExposureSignal> {
        let mut out = BTreeMap::new();
        for r in resources
            .iter()
            .filter(|r| matches!(r.kind, "aws_lb" | "aws_alb"))
        {
            out.insert(r.address.clone(), Self::lb_signal(report, r));
        }
        out
    }

    fn lb_signal(report: &mut ServiceTopology, r: &Resource) -> ExposureSignal {
        let Some(a) = r.block.body.get_attribute("internal") else {
            return ExposureSignal {
                kind: SignalKind::PublicInternet,
                evidence: r.evidence(
                    r.line(),
                    "",
                    "Terraform AWS load balancer defaults to internet-facing (internal = false).",
                ),
                note: None,
            };
        };
        let line = attr_key_line(r, a);
        match parse_bool(&a.value) {
            BoolLit::False => ExposureSignal {
                kind: SignalKind::PublicInternet,
                evidence: r.evidence(
                    line,
                    "/internal",
                    "Terraform AWS load balancer sets internal = false (internet-facing).",
                ),
                note: None,
            },
            BoolLit::True => ExposureSignal {
                kind: SignalKind::InternalService,
                evidence: r.evidence(
                    line,
                    "/internal",
                    "Terraform AWS load balancer sets internal = true.",
                ),
                note: None,
            },
            BoolLit::NonLiteral => {
                record_gap(
                    report,
                    &r.file.path,
                    Some(r.name),
                    format!(
                        "{}: `internal` is non-literal; load balancer exposure is unknown.",
                        r.address
                    ),
                );
                ExposureSignal {
                    kind: SignalKind::UnknownExposure,
                    evidence: r.evidence(
                        line,
                        "/internal",
                        "Non-literal `internal` attribute on load balancer.",
                    ),
                    note: Some("Non-literal load balancer `internal` attribute.".into()),
                }
            }
        }
    }

    fn target_group_lbs(
        resources: &[Resource],
        lb_states: &BTreeMap<String, ExposureSignal>,
    ) -> BTreeMap<String, ExposureSignal> {
        let mut out = BTreeMap::new();
        for r in resources
            .iter()
            .filter(|r| matches!(r.kind, "aws_lb_listener" | "aws_alb_listener"))
        {
            let Some(lb_expr) = attr(&r.block.body, "load_balancer_arn") else {
                continue;
            };
            let Some(lb_sig) = referenced_addresses(r, lb_expr)
                .into_iter()
                .find_map(|a| lb_states.get(&a).cloned())
            else {
                continue;
            };
            for action in r.block.body.get_blocks("default_action") {
                if let Some(tg_expr) = attr(&action.body, "target_group_arn") {
                    for tg_addr in referenced_addresses(r, tg_expr) {
                        out.insert(tg_addr, lb_sig.clone());
                    }
                }
            }
        }
        out
    }

    fn cloud_run_iam_states(
        report: &mut ServiceTopology,
        resources: &[Resource],
    ) -> BTreeMap<String, ExposureSignal> {
        let mut out = BTreeMap::new();
        for r in resources.iter().filter(|r| {
            matches!(
                r.kind,
                "google_cloud_run_v2_service_iam_member"
                    | "google_cloud_run_service_iam_member"
                    | "google_cloud_run_v2_service_iam_binding"
                    | "google_cloud_run_service_iam_binding"
            )
        }) {
            let Some(svc_expr) =
                attr(&r.block.body, "name").or_else(|| attr(&r.block.body, "service"))
            else {
                continue;
            };
            let Some(sig) = Self::inspect_cloud_run_members(report, r) else {
                continue;
            };
            for addr in referenced_addresses(r, svc_expr) {
                out.insert(addr, sig.clone());
            }
        }
        out
    }

    fn inspect_cloud_run_members(
        report: &mut ServiceTopology,
        r: &Resource,
    ) -> Option<ExposureSignal> {
        if let Some(a) = r.block.body.get_attribute("member") {
            let line = attr_key_line(r, a);
            return match literal(&a.value).as_deref() {
                Some("allUsers") => Some(ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/member",
                        "Cloud Run IAM grants invoker access to allUsers.",
                    ),
                    note: None,
                }),
                Some(_) => None,
                None => {
                    record_gap(
                        report,
                        &r.file.path,
                        Some(r.name),
                        format!(
                            "{}: `member` is non-literal; Cloud Run exposure is unknown.",
                            r.address
                        ),
                    );
                    Some(ExposureSignal {
                        kind: SignalKind::UnknownExposure,
                        evidence: r.evidence(line, "/member", "Non-literal Cloud Run IAM member."),
                        note: Some("Non-literal Cloud Run IAM member.".into()),
                    })
                }
            };
        }
        let a = r.block.body.get_attribute("members")?;
        let line = attr_key_line(r, a);
        match literal_string_list(&a.value) {
            Some(list) if list.iter().any(|m| m == "allUsers") => Some(ExposureSignal {
                kind: SignalKind::PublicInternet,
                evidence: r.evidence(line, "/members", "Cloud Run IAM binding includes allUsers."),
                note: None,
            }),
            Some(_) => None,
            None => {
                record_gap(
                    report,
                    &r.file.path,
                    Some(r.name),
                    format!(
                        "{}: `members` is non-literal; Cloud Run exposure is unknown.",
                        r.address
                    ),
                );
                Some(ExposureSignal {
                    kind: SignalKind::UnknownExposure,
                    evidence: r.evidence(line, "/members", "Non-literal Cloud Run IAM members."),
                    note: Some("Non-literal Cloud Run IAM members.".into()),
                })
            }
        }
    }

    fn api_gateway_targets(resources: &[Resource]) -> BTreeMap<String, Vec<ExposureSignal>> {
        let apis: BTreeSet<&str> = resources
            .iter()
            .filter(|r| matches!(r.kind, "aws_apigatewayv2_api" | "aws_api_gateway_rest_api"))
            .map(|r| r.address.as_str())
            .collect();
        let mut out: BTreeMap<String, Vec<ExposureSignal>> = BTreeMap::new();
        if apis.is_empty() {
            return out;
        }
        for r in resources.iter().filter(|r| {
            matches!(
                r.kind,
                "aws_apigatewayv2_integration" | "aws_api_gateway_integration"
            )
        }) {
            let api_expr =
                attr(&r.block.body, "api_id").or_else(|| attr(&r.block.body, "rest_api_id"));
            let linked = api_expr
                .map(|e| referenced_addresses(r, e))
                .unwrap_or_default()
                .iter()
                .any(|a| apis.contains(a.as_str()));
            if !linked {
                continue;
            }
            let Some(uri) = r
                .block
                .body
                .get_attribute("integration_uri")
                .or_else(|| r.block.body.get_attribute("uri"))
            else {
                continue;
            };
            let line = attr_key_line(r, uri);
            for target_addr in referenced_addresses(r, &uri.value) {
                out.entry(target_addr).or_default().push(ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/integration_uri",
                        "Exposed via Terraform AWS API Gateway integration.",
                    ),
                    note: None,
                });
            }
        }
        out
    }
}

struct TfExposure<'x, 'r, 'a> {
    report: &'x mut ServiceTopology,
    resources: &'r [Resource<'a>],
    targets: &'x BTreeMap<String, (String, bool)>,
    workload_images: &'x BTreeMap<String, Vec<String>>,
    net: &'x TfNetworkIndex,
    out: BTreeMap<String, Vec<ExposureSignal>>,
}

impl<'a> TfExposure<'_, '_, 'a> {
    fn run(&mut self) {
        for r in self.resources {
            self.datastore_exposure(r);
            self.workload_exposure(r);
        }
    }

    fn push(&mut self, id: &str, signal: ExposureSignal) {
        self.out.entry(id.to_string()).or_default().push(signal);
    }

    fn datastore_exposure(&mut self, r: &Resource<'a>) {
        let Some((id, true)) = self.targets.get(&r.address).cloned() else {
            return;
        };
        match r.kind {
            "aws_db_instance" | "aws_rds_cluster" => self.aws_db_exposure(r, &id),
            "google_sql_database_instance" => self.gcp_sql_exposure(r, &id),
            k if AZURE_STORES.contains(&k) => self.azure_store_exposure(r, &id),
            _ => {}
        }
        self.attach_sg_signals(r, &id, true);
    }

    fn aws_db_exposure(&mut self, r: &Resource<'a>, id: &str) {
        let Some(a) = r.block.body.get_attribute("publicly_accessible") else {
            self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        r.line(),
                        "",
                        "AWS RDS defaults to publicly_accessible = false.",
                    ),
                    note: None,
                },
            );
            return;
        };
        let line = attr_key_line(r, a);
        match parse_bool(&a.value) {
            BoolLit::True => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/publicly_accessible",
                        "Terraform managed datastore sets publicly_accessible = true.",
                    ),
                    note: None,
                },
            ),
            BoolLit::False => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        line,
                        "/publicly_accessible",
                        "Terraform managed datastore sets publicly_accessible = false.",
                    ),
                    note: None,
                },
            ),
            BoolLit::NonLiteral => self.non_literal_gap(r, id, "publicly_accessible", line),
        }
    }

    fn gcp_sql_exposure(&mut self, r: &Resource<'a>, id: &str) {
        let Some(ip_cfg) =
            block(&r.block.body, "settings").and_then(|s| block(s, "ip_configuration"))
        else {
            return;
        };
        if let Some(a) = ip_cfg.get_attribute("ipv4_enabled") {
            let line = attr_key_line(r, a);
            match parse_bool(&a.value) {
                BoolLit::False => {
                    self.push(
                        id,
                        ExposureSignal {
                            kind: SignalKind::InternalService,
                            evidence: r.evidence(
                                line,
                                "/settings/ip_configuration/ipv4_enabled",
                                "GCP Cloud SQL sets ipv4_enabled = false.",
                            ),
                            note: None,
                        },
                    );
                    return;
                }
                BoolLit::NonLiteral => {
                    self.non_literal_gap(r, id, "settings.ip_configuration.ipv4_enabled", line);
                    return;
                }
                BoolLit::True => {}
            }
        }
        self.gcp_authorized_networks(r, id, ip_cfg);
    }

    fn gcp_authorized_networks(&mut self, r: &Resource<'a>, id: &str, ip_cfg: &Body) {
        let mut saw_authorized = false;
        for net in ip_cfg.get_blocks("authorized_networks") {
            saw_authorized = true;
            let Some(val) = net.body.get_attribute("value") else {
                continue;
            };
            let line = attr_key_line(r, val);
            match literal(&val.value).as_deref() {
                Some("0.0.0.0/0" | "::/0") => self.push(
                    id,
                    ExposureSignal {
                        kind: SignalKind::PublicInternet,
                        evidence: r.evidence(
                            line,
                            "/settings/ip_configuration/authorized_networks",
                            "GCP Cloud SQL authorizes 0.0.0.0/0 public network access.",
                        ),
                        note: None,
                    },
                ),
                Some(_) => self.push(
                    id,
                    ExposureSignal {
                        kind: SignalKind::InternalService,
                        evidence: r.evidence(
                            line,
                            "/settings/ip_configuration/authorized_networks",
                            "GCP Cloud SQL restricts authorized_networks to non-wildcard CIDR.",
                        ),
                        note: None,
                    },
                ),
                None => self.non_literal_gap(r, id, "authorized_networks.value", line),
            }
        }
        if !saw_authorized {
            self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        r.line(),
                        "/settings/ip_configuration",
                        "GCP Cloud SQL declares no wildcard authorized_networks.",
                    ),
                    note: None,
                },
            );
        }
    }

    fn azure_store_exposure(&mut self, r: &Resource<'a>, id: &str) {
        let Some(a) = r.block.body.get_attribute("public_network_access_enabled") else {
            return;
        };
        let line = attr_key_line(r, a);
        match parse_bool(&a.value) {
            BoolLit::True => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/public_network_access_enabled",
                        "Azure managed datastore sets public_network_access_enabled = true.",
                    ),
                    note: None,
                },
            ),
            BoolLit::False => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        line,
                        "/public_network_access_enabled",
                        "Azure managed datastore sets public_network_access_enabled = false.",
                    ),
                    note: None,
                },
            ),
            BoolLit::NonLiteral => {
                self.non_literal_gap(r, id, "public_network_access_enabled", line);
            }
        }
    }

    fn workload_exposure(&mut self, r: &Resource<'a>) {
        let Some((id, false)) = self.targets.get(&r.address).cloned() else {
            return;
        };
        if self
            .workload_images
            .get(&id)
            .is_some_and(|imgs| imgs.iter().any(|i| is_proxy_image(i)))
        {
            self.push(
                &id,
                ExposureSignal {
                    kind: SignalKind::EdgeDmz,
                    evidence: r.evidence(
                        r.line(),
                        "",
                        "Proxy/gateway container image indicates edge/DMZ role.",
                    ),
                    note: Some("Proxy/gateway container image.".into()),
                },
            );
        }
        match r.kind {
            "azurerm_container_app" => self.azure_container_app(r, &id),
            "google_cloud_run_v2_service" | "google_cloud_run_service" => {
                self.cloud_run_exposure(r, &id);
            }
            "aws_ecs_service" => self.ecs_lb_exposure(r, &id),
            _ => {}
        }
        if let Some(signals) = self.net.api_gw_targets.get(&r.address) {
            for sig in signals {
                self.push(&id, sig.clone());
            }
        }
        self.attach_sg_signals(r, &id, false);
    }

    fn azure_container_app(&mut self, r: &Resource<'a>, id: &str) {
        let Some(ingress) = block(&r.block.body, "ingress") else {
            self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        r.line(),
                        "",
                        "Azure Container App declares no ingress block.",
                    ),
                    note: None,
                },
            );
            return;
        };
        let Some(a) = ingress.get_attribute("external_enabled") else {
            self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        r.line(),
                        "/ingress",
                        "Azure Container App ingress defaults to external_enabled = false.",
                    ),
                    note: None,
                },
            );
            return;
        };
        let line = attr_key_line(r, a);
        match parse_bool(&a.value) {
            BoolLit::True => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/ingress/external_enabled",
                        "Azure Container App sets ingress.external_enabled = true.",
                    ),
                    note: None,
                },
            ),
            BoolLit::False => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        line,
                        "/ingress/external_enabled",
                        "Azure Container App sets ingress.external_enabled = false.",
                    ),
                    note: None,
                },
            ),
            BoolLit::NonLiteral => self.non_literal_gap(r, id, "ingress.external_enabled", line),
        }
    }

    fn cloud_run_exposure(&mut self, r: &Resource<'a>, id: &str) {
        if let Some(sig) = self.net.cloud_run_public.get(&r.address) {
            self.push(id, sig.clone());
        }
        let Some(a) = r.block.body.get_attribute("ingress") else {
            return;
        };
        let line = attr_key_line(r, a);
        match literal(&a.value).as_deref() {
            Some("INGRESS_TRAFFIC_INTERNAL_ONLY") => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        line,
                        "/ingress",
                        "Cloud Run sets ingress = INGRESS_TRAFFIC_INTERNAL_ONLY.",
                    ),
                    note: None,
                },
            ),
            Some(_) => {}
            None => self.non_literal_gap(r, id, "ingress", line),
        }
    }

    fn ecs_lb_exposure(&mut self, r: &Resource<'a>, id: &str) {
        for lb in r.block.body.get_blocks("load_balancer") {
            let Some(tg_expr) = attr(&lb.body, "target_group_arn") else {
                continue;
            };
            for addr in referenced_addresses(r, tg_expr) {
                if let Some(sig) = self.net.tg_to_lb.get(&addr) {
                    self.push(id, sig.clone());
                }
            }
        }
    }

    fn attach_sg_signals(&mut self, r: &Resource<'a>, id: &str, is_datastore: bool) {
        for addr in sg_references(r) {
            let Some(state) = self.net.sg_states.get(&addr) else {
                continue;
            };
            let sig = match state {
                SgState::Public(ev) => ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: ev.clone(),
                    note: None,
                },
                SgState::Unknown(ev) => ExposureSignal {
                    kind: SignalKind::UnknownExposure,
                    evidence: ev.clone(),
                    note: Some("Attached security group has non-literal CIDR block.".into()),
                },
                SgState::Private(ev) if !is_datastore => ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: ev.clone(),
                    note: None,
                },
                SgState::Private(_) => continue,
            };
            self.push(id, sig);
        }
    }

    fn non_literal_gap(&mut self, r: &Resource<'a>, id: &str, field: &str, line: Option<u32>) {
        record_gap(
            self.report,
            &r.file.path,
            Some(r.name),
            format!(
                "{}: `{field}` is non-literal (var/local/module/expression not evaluated); exposure is unknown.",
                r.address
            ),
        );
        self.push(
            id,
            ExposureSignal {
                kind: SignalKind::UnknownExposure,
                evidence: r.evidence(
                    line,
                    &format!("/{}", field.replace('.', "/")),
                    &format!("Non-literal `{field}` attribute leaves exposure unknown."),
                ),
                note: Some(format!("Non-literal `{field}` attribute.")),
            },
        );
    }
}

struct TfK8sExposure<'x, 'r, 'a> {
    report: &'x mut ServiceTopology,
    resources: &'r [Resource<'a>],
    targets: &'x BTreeMap<String, (String, bool)>,
    workload_images: &'x BTreeMap<String, Vec<String>>,
    out: &'x mut BTreeMap<String, Vec<ExposureSignal>>,
}

impl<'a> TfK8sExposure<'_, '_, 'a> {
    fn run(&mut self) {
        let mut by_name: BTreeMap<(String, String), String> = BTreeMap::new();
        for r in self
            .resources
            .iter()
            .filter(|r| matches!(r.kind, "kubernetes_service" | "kubernetes_service_v1"))
        {
            let Some((id, _)) = self.targets.get(&r.address).cloned() else {
                continue;
            };
            let ns = k8s_tf_namespace(&r.block.body);
            if let Some(name) = block(&r.block.body, "metadata")
                .and_then(|m| attr(m, "name"))
                .and_then(literal)
            {
                by_name.insert((ns, name), id.clone());
            }
            self.service_type(r, &id);
        }
        for r in self
            .resources
            .iter()
            .filter(|r| matches!(r.kind, "kubernetes_ingress" | "kubernetes_ingress_v1"))
        {
            self.ingress(r, &by_name);
        }
    }

    fn push(&mut self, id: &str, signal: ExposureSignal) {
        self.out.entry(id.to_string()).or_default().push(signal);
    }

    fn has_proxy(&self, id: &str) -> bool {
        self.workload_images
            .get(id)
            .is_some_and(|imgs| imgs.iter().any(|i| is_proxy_image(i)))
    }

    fn service_type(&mut self, r: &Resource<'a>, id: &str) {
        let Some(spec) = block(&r.block.body, "spec") else {
            return;
        };
        let Some(a) = spec.get_attribute("type") else {
            self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        r.line(),
                        "/spec",
                        "Kubernetes Service defaults to ClusterIP.",
                    ),
                    note: None,
                },
            );
            return;
        };
        let line = attr_key_line(r, a);
        match literal(&a.value).as_deref() {
            Some("LoadBalancer" | "NodePort") => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::PublicInternet,
                    evidence: r.evidence(
                        line,
                        "/spec/type",
                        "Terraform Kubernetes Service exposes workload externally.",
                    ),
                    note: None,
                },
            ),
            Some("ClusterIP" | "ExternalName") => self.push(
                id,
                ExposureSignal {
                    kind: SignalKind::InternalService,
                    evidence: r.evidence(
                        line,
                        "/spec/type",
                        "Terraform Kubernetes Service is cluster-internal.",
                    ),
                    note: None,
                },
            ),
            _ => {
                record_gap(
                    self.report,
                    &r.file.path,
                    Some(r.name),
                    format!(
                        "{}: `spec.type` is non-literal; exposure is unknown.",
                        r.address
                    ),
                );
                self.push(
                    id,
                    ExposureSignal {
                        kind: SignalKind::UnknownExposure,
                        evidence: r.evidence(line, "/spec/type", "Non-literal Service spec.type."),
                        note: Some("Non-literal spec.type.".into()),
                    },
                );
            }
        }
    }

    fn ingress(&mut self, r: &Resource<'a>, by_name: &BTreeMap<(String, String), String>) {
        let ns = k8s_tf_namespace(&r.block.body);
        let Some(spec) = block(&r.block.body, "spec") else {
            return;
        };
        for rule in spec.get_blocks("rule") {
            for http in rule.body.get_blocks("http") {
                for path in http.body.get_blocks("path") {
                    if let Some(backend) = block(&path.body, "backend") {
                        self.backend(r, &ns, backend, by_name);
                    }
                }
            }
        }
        if let Some(backend) = block(spec, "default_backend") {
            self.backend(r, &ns, backend, by_name);
        }
    }

    fn backend(
        &mut self,
        r: &Resource<'a>,
        ns: &str,
        backend: &Body,
        by_name: &BTreeMap<(String, String), String>,
    ) {
        let attr_ref = block(backend, "service")
            .and_then(|s| s.get_attribute("name"))
            .or_else(|| backend.get_attribute("service_name"));
        let Some(a) = attr_ref else {
            return;
        };
        let line = attr_key_line(r, a);
        let target_id = literal(&a.value)
            .and_then(|name| by_name.get(&(ns.to_string(), name)).cloned())
            .or_else(|| {
                referenced_addresses(r, &a.value)
                    .into_iter()
                    .find_map(|addr| {
                        self.targets
                            .get(&addr)
                            .filter(|(_, ds)| !*ds)
                            .map(|(id, _)| id.clone())
                    })
            });
        if let Some(id) = target_id {
            let kind = if self.has_proxy(&id) {
                SignalKind::EdgeDmz
            } else {
                SignalKind::PublicInternet
            };
            self.push(
                &id,
                ExposureSignal {
                    kind,
                    evidence: r.evidence(
                        line,
                        "/spec/rule/http/path/backend",
                        "Terraform Kubernetes Ingress routes traffic to this workload.",
                    ),
                    note: None,
                },
            );
            return;
        }
        if literal(&a.value).is_none() {
            record_gap(
                self.report,
                &r.file.path,
                Some(r.name),
                format!(
                    "{}: Ingress backend service name is non-literal; exposure is unknown.",
                    r.address
                ),
            );
        }
    }
}

fn sg_references(r: &Resource<'_>) -> Vec<String> {
    let mut refs = Vec::new();
    for key in [
        "vpc_security_group_ids",
        "security_group_ids",
        "security_groups",
    ] {
        if let Some(e) = attr(&r.block.body, key) {
            refs.extend(referenced_addresses(r, e));
        }
    }
    for sub in ["network_configuration", "vpc_config"] {
        if let Some(b) = block(&r.block.body, sub) {
            for key in ["security_groups", "security_group_ids"] {
                if let Some(e) = attr(b, key) {
                    refs.extend(referenced_addresses(r, e));
                }
            }
        }
    }
    refs
}

fn attr_key_line(r: &Resource<'_>, a: &Attribute) -> Option<u32> {
    r.file.line(a.key.span()).or_else(|| r.file.line(a.span()))
}

fn parse_bool(expr: &Expression) -> BoolLit {
    match expr {
        Expression::Parenthesis(p) => parse_bool(p.inner()),
        Expression::Bool(b) if *b.value() => BoolLit::True,
        Expression::Bool(_) => BoolLit::False,
        _ => BoolLit::NonLiteral,
    }
}

fn literal_string_list(expr: &Expression) -> Option<Vec<String>> {
    let Expression::Array(items) = expr else {
        return None;
    };
    items.iter().map(literal).collect()
}

fn classify_cidr_expr(
    r: &Resource<'_>,
    key: &str,
    expr: &Expression,
    line: Option<u32>,
    report: &mut ServiceTopology,
) -> Option<SgState> {
    let cidrs = match expr {
        Expression::Array(_) => literal_string_list(expr),
        _ => literal(expr).map(|s| vec![s]),
    };
    match cidrs {
        Some(list) if list.iter().any(|c| c == "0.0.0.0/0" || c == "::/0") => {
            Some(SgState::Public(r.evidence(
                line,
                &format!("/{key}"),
                "Security group allows ingress from 0.0.0.0/0 or ::/0.",
            )))
        }
        Some(list) if !list.is_empty() => Some(SgState::Private(r.evidence(
            line,
            &format!("/{key}"),
            "Security group restricts ingress to specific literal CIDRs.",
        ))),
        Some(_) => None,
        None => {
            record_gap(
                report,
                &r.file.path,
                Some(r.name),
                format!(
                    "{}: `{key}` is non-literal; security group exposure is unknown.",
                    r.address
                ),
            );
            Some(SgState::Unknown(r.evidence(
                line,
                &format!("/{key}"),
                "Non-literal CIDR block on security group.",
            )))
        }
    }
}

fn merge_sg_state(slot: &mut Option<SgState>, incoming: Option<SgState>) {
    let Some(next) = incoming else { return };
    let rank = |s: &SgState| match s {
        SgState::Public(_) => 3,
        SgState::Unknown(_) => 2,
        SgState::Private(_) => 1,
    };
    if slot.as_ref().is_none_or(|cur| rank(&next) > rank(cur)) {
        *slot = Some(next);
    }
}

fn referenced_addresses(r: &Resource<'_>, expr: &Expression) -> Vec<String> {
    let prefix = &r.address[..r.address.len() - r.kind.len() - r.name.len() - 1];
    let mut refs = References::default();
    refs.visit_expr(expr);
    refs.0
        .into_iter()
        .filter(|p| p.len() >= 2 && !matches!(p[0].as_str(), "var" | "local" | "module" | "data"))
        .map(|p| format!("{prefix}{}.{}", p[0], p[1]))
        .collect()
}

fn k8s_tf_namespace(body: &Body) -> String {
    block(body, "metadata")
        .and_then(|m| attr(m, "namespace"))
        .and_then(literal)
        .unwrap_or_else(|| "default".into())
}
