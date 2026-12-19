//! Static trust-boundary and datastore-exposure classification across Compose,
//! Kubernetes, and Terraform deployments (ADR 0033).
//!
//! Purely static: never queries a cluster, cloud API, or database, and never
//! evaluates Terraform variables/locals or unrendered Helm/Kustomize templates.

use std::collections::{BTreeMap, BTreeSet};

use serde_yaml_ng::Value;
use svelo_core::display::one_line;
use svelo_core::{
    DatastoreExposure, ServiceDiagnostic, ServiceEvidence, ServiceTopology, ServiceTrustZone,
    TrustZone,
};
use svelo_flow_common::support::diagnostic;

/// Lightweight reference to one Kubernetes YAML document.
pub(super) struct K8sDoc<'a> {
    pub file: &'a str,
    pub bundle: &'a str,
    pub doc: &'a Value,
}

/// Lightweight exposure view of one deployment.
pub(super) struct DeploymentExposure<'a> {
    pub id: &'a str,
    pub file: &'a str,
    pub has_deployment_manifest: bool,
    pub exposure: &'a [ExposureSignal],
}

/// Known reverse-proxy / API-gateway container image repository names.
const PROXY_IMAGES: &[&str] = &[
    "nginx",
    "envoy",
    "traefik",
    "haproxy",
    "kong",
    "caddy",
    "yarp",
    "spring-cloud-gateway",
    "apisix",
    "krakend",
    "ambassador",
    "emissary",
    "zuul",
    "varnish",
];

/// Kubernetes Service annotations that mark a LoadBalancer as internal-only.
const INTERNAL_LB_ANNOTATIONS: &[(&str, &str)] = &[
    (
        "service.beta.kubernetes.io/aws-load-balancer-internal",
        "true",
    ),
    (
        "service.beta.kubernetes.io/aws-load-balancer-scheme",
        "internal",
    ),
    ("networking.gke.io/load-balancer-type", "internal"),
    ("cloud.google.com/load-balancer-type", "internal"),
    (
        "service.beta.kubernetes.io/azure-load-balancer-internal",
        "true",
    ),
    ("oci.oraclecloud.com/load-balancer-internal", "true"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SignalKind {
    PublicInternet,
    EdgeDmz,
    InternalService,
    LoopbackOnly,
    UnknownExposure,
}

#[derive(Debug, Clone)]
pub(super) struct ExposureSignal {
    pub kind: SignalKind,
    pub evidence: ServiceEvidence,
    pub note: Option<String>,
}

/// True when `image` names a well-known proxy/gateway image repository.
pub(super) fn is_proxy_image(image: &str) -> bool {
    let lower = image.trim().to_ascii_lowercase();
    let without_digest = lower.split('@').next().unwrap_or("");
    let repo = without_digest.rsplit('/').next().unwrap_or("");
    let name = repo.split(':').next().unwrap_or("");
    PROXY_IMAGES.contains(&name)
}

/// Sanitized single-line `ServiceEvidence` builder.
pub(super) fn make_evidence(
    file: &str,
    pointer: String,
    line: Option<u32>,
    description: &str,
) -> ServiceEvidence {
    ServiceEvidence {
        file: file.to_string(),
        pointer,
        line,
        description: one_line(description).into_owned(),
    }
}

/// Records a trust-boundary gap both on `report.diagnostics` (`complete = false`)
/// and on `report.trust_boundaries.diagnostics`.
pub(super) fn record_gap(
    report: &mut ServiceTopology,
    file: &str,
    service: Option<&str>,
    message: String,
) {
    let clean = one_line(&message).into_owned();
    report.trust_boundaries.diagnostics.push(ServiceDiagnostic {
        file: file.to_string(),
        service: service.map(str::to_string),
        message: clean.clone(),
    });
    diagnostic(report, file, service, clean);
}

/// Precomputed per-file line table for Compose service keys (built once per file).
pub(super) struct ComposeFileIndex {
    /// Service name -> (service_line, child_key -> line).
    service_lines: BTreeMap<String, (u32, BTreeMap<String, u32>)>,
    internal_networks: BTreeSet<String>,
}

struct ComposeSvcCtx<'a> {
    file: &'a str,
    name: &'a str,
    ptr: String,
    value: &'a Value,
}

impl ComposeFileIndex {
    pub(super) fn build(text: &str, doc: &Value) -> Self {
        let mut internal_networks = BTreeSet::new();
        for (name, def) in doc["networks"].as_mapping().into_iter().flatten() {
            if let Some(net) = name.as_str()
                && def["internal"].as_bool() == Some(true)
            {
                internal_networks.insert(net.to_string());
            }
        }
        let service_lines = Self::scan_lines(text);
        Self {
            service_lines,
            internal_networks,
        }
    }

    fn scan_lines(text: &str) -> BTreeMap<String, (u32, BTreeMap<String, u32>)> {
        let mut out: BTreeMap<String, (u32, BTreeMap<String, u32>)> = BTreeMap::new();
        let mut in_services = false;
        let mut svc_indent: Option<usize> = None;
        let mut current: Option<String> = None;
        for (idx, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = raw.len() - raw.trim_start().len();
            let line = u32::try_from(idx + 1).unwrap_or(u32::MAX);
            if indent == 0 {
                in_services = trimmed.starts_with("services:");
                svc_indent = None;
                current = None;
                continue;
            }
            if !in_services {
                continue;
            }
            let Some(key) = Self::yaml_key(trimmed) else {
                continue;
            };
            let base = *svc_indent.get_or_insert(indent);
            if indent == base {
                current = Some(key.to_string());
                out.entry(key.to_string())
                    .or_insert((line, BTreeMap::new()));
            } else if indent > base
                && let Some(svc) = current.as_ref()
                && let Some((_, keys)) = out.get_mut(svc)
            {
                keys.entry(key.to_string()).or_insert(line);
            }
        }
        out
    }

    fn yaml_key(trimmed: &str) -> Option<&str> {
        if trimmed.starts_with('-') {
            return None;
        }
        let key = trimmed.split(':').next()?.trim();
        let key = key.trim_matches(['"', '\'']);
        (!key.is_empty()).then_some(key)
    }

    fn line_of(&self, service: &str, key: Option<&str>) -> Option<u32> {
        let (svc_line, children) = self.service_lines.get(service)?;
        match key {
            Some(k) => children.get(k).copied().or(Some(*svc_line)),
            None => Some(*svc_line),
        }
    }

    /// Collects static trust-boundary signals for one Compose service.
    pub(super) fn signals(
        &self,
        file: &str,
        name: &str,
        value: &Value,
        report: &mut ServiceTopology,
    ) -> Vec<ExposureSignal> {
        let ctx = ComposeSvcCtx {
            file,
            name,
            ptr: format!("/services/{}", escape_ptr(name)),
            value,
        };
        let mut signals = Vec::new();
        self.check_network_mode(&ctx, report, &mut signals);
        let published = self.check_ports(&ctx, report, &mut signals);
        self.check_proxy_or_bridge(&ctx, published, &mut signals);
        self.check_internal_fallback(&ctx, &mut signals);
        signals
    }

    fn check_network_mode(
        &self,
        ctx: &ComposeSvcCtx<'_>,
        report: &mut ServiceTopology,
        out: &mut Vec<ExposureSignal>,
    ) {
        let Some(mode) = ctx.value.get("network_mode").filter(|v| !v.is_null()) else {
            return;
        };
        let line = self.line_of(ctx.name, Some("network_mode"));
        let raw = mode.as_str().unwrap_or("");
        if raw == "host" || raw.starts_with("service:") || raw.contains('$') || raw.is_empty() {
            record_gap(
                report,
                ctx.file,
                Some(ctx.name),
                format!(
                    "Compose service `{}` uses network_mode `{raw}`; static exposure is unknown.",
                    ctx.name
                ),
            );
            out.push(ExposureSignal {
                kind: SignalKind::UnknownExposure,
                evidence: make_evidence(
                    ctx.file,
                    format!("{}/network_mode", ctx.ptr),
                    line,
                    &format!("Compose network_mode `{raw}` cannot be classified statically."),
                ),
                note: Some(format!(
                    "Compose network_mode `{raw}` leaves exposure unknown."
                )),
            });
        }
    }

    fn check_ports(
        &self,
        ctx: &ComposeSvcCtx<'_>,
        report: &mut ServiceTopology,
        out: &mut Vec<ExposureSignal>,
    ) -> bool {
        let Some(ports) = ctx.value.get("ports").filter(|v| !v.is_null()) else {
            return false;
        };
        let line = self.line_of(ctx.name, Some("ports"));
        let Some(seq) = ports.as_sequence() else {
            record_gap(
                report,
                ctx.file,
                Some(ctx.name),
                format!(
                    "Compose service `{}` has non-list `ports`; exposure is unknown.",
                    ctx.name
                ),
            );
            out.push(ExposureSignal {
                kind: SignalKind::UnknownExposure,
                evidence: make_evidence(
                    ctx.file,
                    format!("{}/ports", ctx.ptr),
                    line,
                    "Non-list Compose ports entry; exposure is unknown.",
                ),
                note: Some("Interpolated or non-list Compose ports.".into()),
            });
            return false;
        };
        let mut published_public = false;
        for (idx, item) in seq.iter().enumerate() {
            let item_ptr = format!("{}/ports/{idx}", ctx.ptr);
            match parse_compose_port(item) {
                PortExposure::Public(desc) => {
                    published_public = true;
                    out.push(ExposureSignal {
                        kind: SignalKind::PublicInternet,
                        evidence: make_evidence(ctx.file, item_ptr, line, &desc),
                        note: None,
                    });
                }
                PortExposure::Loopback(desc) => out.push(ExposureSignal {
                    kind: SignalKind::LoopbackOnly,
                    evidence: make_evidence(ctx.file, item_ptr, line, &desc),
                    note: Some("Published on loopback interface only.".into()),
                }),
                PortExposure::Unknown(reason) => {
                    record_gap(
                        report,
                        ctx.file,
                        Some(ctx.name),
                        format!(
                            "Compose service `{}` port `{reason}`; exposure is unknown.",
                            ctx.name
                        ),
                    );
                    out.push(ExposureSignal {
                        kind: SignalKind::UnknownExposure,
                        evidence: make_evidence(ctx.file, item_ptr, line, &reason),
                        note: Some(reason),
                    });
                }
            }
        }
        published_public
    }

    fn check_proxy_or_bridge(
        &self,
        ctx: &ComposeSvcCtx<'_>,
        published: bool,
        out: &mut Vec<ExposureSignal>,
    ) {
        if let Some(img) = ctx.value["image"].as_str()
            && is_proxy_image(img)
        {
            out.push(ExposureSignal {
                kind: SignalKind::EdgeDmz,
                evidence: make_evidence(
                    ctx.file,
                    format!("{}/image", ctx.ptr),
                    self.line_of(ctx.name, Some("image")),
                    &format!("Proxy/gateway image `{img}` indicates edge/DMZ role."),
                ),
                note: Some(format!("Proxy/gateway image `{img}`.")),
            });
            return;
        }
        if published && self.uses_internal_network(ctx.value) {
            out.push(ExposureSignal {
                kind: SignalKind::EdgeDmz,
                evidence: make_evidence(
                    ctx.file,
                    format!("{}/networks", ctx.ptr),
                    self.line_of(ctx.name, Some("networks")),
                    "Service bridges a published host port and an internal: true Compose network.",
                ),
                note: Some(
                    "Bridges published host port and internal: true Compose network.".into(),
                ),
            });
        }
    }

    fn uses_internal_network(&self, value: &Value) -> bool {
        if self.internal_networks.is_empty() {
            return false;
        }
        if let Some(seq) = value["networks"].as_sequence() {
            return seq
                .iter()
                .filter_map(Value::as_str)
                .any(|n| self.internal_networks.contains(n));
        }
        if let Some(map) = value["networks"].as_mapping() {
            return map
                .keys()
                .filter_map(Value::as_str)
                .any(|n| self.internal_networks.contains(n));
        }
        false
    }

    fn check_internal_fallback(&self, ctx: &ComposeSvcCtx<'_>, out: &mut Vec<ExposureSignal>) {
        if !out.is_empty() {
            return;
        }
        let (key, desc) = if ctx.value.get("expose").is_some_and(|v| !v.is_null()) {
            (
                Some("expose"),
                "Compose `expose:` publishes container ports only to internal networks.",
            )
        } else if self.uses_internal_network(ctx.value) {
            (
                Some("networks"),
                "Compose service attached to an `internal: true` network without published ports.",
            )
        } else {
            (None, "Compose service declares no published host `ports:`.")
        };
        let pointer = key.map_or_else(|| ctx.ptr.clone(), |k| format!("{}/{k}", ctx.ptr));
        out.push(ExposureSignal {
            kind: SignalKind::InternalService,
            evidence: make_evidence(ctx.file, pointer, self.line_of(ctx.name, key), desc),
            note: None,
        });
    }
}

enum PortExposure {
    Public(String),
    Loopback(String),
    Unknown(String),
}

fn parse_compose_port(item: &Value) -> PortExposure {
    match item {
        Value::Number(n) => {
            PortExposure::Public(format!("Published host port `{n}` on all interfaces."))
        }
        Value::String(s) => parse_short_port(s),
        Value::Mapping(map) => parse_long_port(map),
        _ => PortExposure::Unknown("unreadable port entry".into()),
    }
}

fn parse_short_port(raw: &str) -> PortExposure {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('$') {
        return PortExposure::Unknown(format!("interpolated or empty port `{trimmed}`"));
    }
    let body = trimmed.split('/').next().unwrap_or(trimmed);
    if let Some(rest) = body.strip_prefix('[') {
        let Some((ip, _)) = rest.split_once(']') else {
            return PortExposure::Unknown(format!("malformed IPv6 port `{trimmed}`"));
        };
        return classify_host_ip(ip, trimmed);
    }
    let parts: Vec<&str> = body.split(':').collect();
    match parts.as_slice() {
        [ip, _, _] => classify_host_ip(ip, trimmed),
        [_] | [_, _] => PortExposure::Public(format!(
            "Published host port `{trimmed}` defaults to 0.0.0.0."
        )),
        _ => PortExposure::Unknown(format!("unrecognized port syntax `{trimmed}`")),
    }
}

fn parse_long_port(map: &serde_yaml_ng::Mapping) -> PortExposure {
    for key in ["host_ip", "published", "target"] {
        if let Some(s) = map.get(Value::String(key.into())).and_then(Value::as_str)
            && s.contains('$')
        {
            return PortExposure::Unknown(format!("interpolated long-form port `{key}: {s}`"));
        }
    }
    let host_ip = map
        .get(Value::String("host_ip".into()))
        .and_then(Value::as_str)
        .unwrap_or("");
    let published = map
        .get(Value::String("published".into()))
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_else(|| "*".into());
    classify_host_ip(
        host_ip,
        &format!("host_ip={host_ip}, published={published}"),
    )
}

fn classify_host_ip(ip: &str, raw: &str) -> PortExposure {
    let lower = ip.trim().to_ascii_lowercase();
    if lower == "127.0.0.1" || lower.starts_with("127.") || lower == "localhost" || lower == "::1" {
        PortExposure::Loopback(format!(
            "Published port `{raw}` bound to loopback `{lower}`."
        ))
    } else if lower.is_empty() || lower == "0.0.0.0" || lower == "::" || lower == "*" {
        PortExposure::Public(format!("Published host port `{raw}` binds all interfaces."))
    } else {
        PortExposure::Public(format!(
            "Published host port `{raw}` binds non-loopback `{lower}`."
        ))
    }
}

/// Precomputed Kubernetes exposure index for one set of manifest documents.
pub(super) struct K8sExposureIndex<'a> {
    documents: Vec<K8sDoc<'a>>,
    /// `(bundle, namespace)` where an Ingress or HTTPRoute has an unreadable/interpolated backend.
    unreadable_ingress_scopes: BTreeSet<(String, String)>,
    /// `(bundle, namespace, service_name)` -> list of Ingress/HTTPRoute evidences targeting it.
    ingress_targets: BTreeMap<(String, String, String), Vec<ServiceEvidence>>,
}

impl<'a> K8sExposureIndex<'a> {
    pub(super) fn build(documents: Vec<K8sDoc<'a>>, report: &mut ServiceTopology) -> Self {
        let mut unreadable_ingress_scopes = BTreeSet::new();
        let mut ingress_targets: BTreeMap<(String, String, String), Vec<ServiceEvidence>> =
            BTreeMap::new();
        for m in &documents {
            let kind = m.doc["kind"].as_str().unwrap_or("");
            let ns = k8s_namespace(m.doc);
            if kind == "Ingress" {
                Self::index_ingress(
                    m,
                    ns,
                    &mut ingress_targets,
                    &mut unreadable_ingress_scopes,
                    report,
                );
            } else if kind == "HTTPRoute" {
                Self::index_http_route(
                    m,
                    ns,
                    &mut ingress_targets,
                    &mut unreadable_ingress_scopes,
                    report,
                );
            }
        }
        Self {
            documents,
            unreadable_ingress_scopes,
            ingress_targets,
        }
    }

    fn index_ingress(
        m: &K8sDoc<'_>,
        ns: &str,
        targets: &mut BTreeMap<(String, String, String), Vec<ServiceEvidence>>,
        unreadable: &mut BTreeSet<(String, String)>,
        report: &mut ServiceTopology,
    ) {
        let mut backends = Vec::new();
        if !m.doc["spec"]["defaultBackend"].is_null() {
            backends.push(("/spec/defaultBackend", &m.doc["spec"]["defaultBackend"]));
        }
        for (ri, rule) in m.doc["spec"]["rules"]
            .as_sequence()
            .into_iter()
            .flatten()
            .enumerate()
        {
            for (pi, path) in rule["http"]["paths"]
                .as_sequence()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if !path["backend"].is_null() {
                    let _ = (ri, pi);
                    backends.push(("/spec/rules/http/paths/backend", &path["backend"]));
                }
            }
        }
        for (ptr, backend) in backends {
            let svc_name = backend["service"]["name"]
                .as_str()
                .or_else(|| backend["serviceName"].as_str());
            match svc_name {
                Some(name) if !name.is_empty() && !name.contains(['$', '{']) => {
                    let key = (m.bundle.to_string(), ns.to_string(), name.to_string());
                    targets.entry(key).or_default().push(make_evidence(
                        m.file,
                        ptr.to_string(),
                        None,
                        &format!("Kubernetes Ingress routes traffic to Service `{name}`."),
                    ));
                }
                _ => {
                    unreadable.insert((m.bundle.to_string(), ns.to_string()));
                    record_gap(
                        report,
                        m.file,
                        m.doc["metadata"]["name"].as_str(),
                        "Kubernetes Ingress has an unreadable or interpolated backend; exposure is unknown.".into(),
                    );
                }
            }
        }
    }

    fn index_http_route(
        m: &K8sDoc<'_>,
        ns: &str,
        targets: &mut BTreeMap<(String, String, String), Vec<ServiceEvidence>>,
        unreadable: &mut BTreeSet<(String, String)>,
        report: &mut ServiceTopology,
    ) {
        for rule in m.doc["spec"]["rules"].as_sequence().into_iter().flatten() {
            for bref in rule["backendRefs"].as_sequence().into_iter().flatten() {
                let target_ns = bref["namespace"].as_str().unwrap_or(ns);
                match bref["name"].as_str() {
                    Some(name) if !name.is_empty() && !name.contains(['$', '{']) => {
                        let key = (
                            m.bundle.to_string(),
                            target_ns.to_string(),
                            name.to_string(),
                        );
                        targets.entry(key).or_default().push(make_evidence(
                            m.file,
                            "/spec/rules/backendRefs".to_string(),
                            None,
                            &format!("Gateway API HTTPRoute routes traffic to Service `{name}`."),
                        ));
                    }
                    _ => {
                        unreadable.insert((m.bundle.to_string(), target_ns.to_string()));
                        record_gap(
                            report,
                            m.file,
                            m.doc["metadata"]["name"].as_str(),
                            "Gateway API HTTPRoute has an unreadable or interpolated backendRef; exposure is unknown.".into(),
                        );
                    }
                }
            }
        }
    }

    /// Collects static trust-boundary signals for one Kubernetes workload.
    pub(super) fn signals(
        &self,
        bundle: &str,
        ns: &str,
        pod_labels: &BTreeMap<String, String>,
        images: &[(String, String)],
        report: &mut ServiceTopology,
    ) -> Vec<ExposureSignal> {
        let mut out = Vec::new();
        let has_proxy = images.iter().any(|(_, img)| is_proxy_image(img));
        let mut matched_service = false;
        let mut public_via_ingress = false;
        for m in &self.documents {
            if m.bundle != bundle || k8s_namespace(m.doc) != ns {
                continue;
            }
            match m.doc["kind"].as_str() {
                Some("Service") if k8s_service_selects(m.doc, pod_labels) => {
                    matched_service = true;
                    let exposed = self.service_signals(m, has_proxy, report, &mut out);
                    public_via_ingress |= exposed;
                }
                Some("NetworkPolicy") if k8s_netpol_selects(m.doc, pod_labels) => {
                    out.push(ExposureSignal {
                        kind: SignalKind::InternalService,
                        evidence: make_evidence(
                            m.file,
                            "/spec/podSelector".into(),
                            None,
                            "Kubernetes NetworkPolicy restricts ingress to this workload.",
                        ),
                        note: None,
                    });
                }
                _ => {}
            }
        }
        if has_proxy
            && !out.iter().any(|s| s.kind == SignalKind::EdgeDmz)
            && let Some((ptr, img)) = images.iter().find(|(_, i)| is_proxy_image(i))
        {
            out.push(ExposureSignal {
                kind: SignalKind::EdgeDmz,
                evidence: make_evidence(
                    "",
                    ptr.clone(),
                    None,
                    &format!("Proxy/gateway container image `{img}` indicates edge/DMZ role."),
                ),
                note: Some(format!("Proxy/gateway image `{img}`.")),
            });
        }
        if matched_service
            && !public_via_ingress
            && self
                .unreadable_ingress_scopes
                .contains(&(bundle.to_string(), ns.to_string()))
        {
            out.push(ExposureSignal {
                kind: SignalKind::UnknownExposure,
                evidence: make_evidence(
                    "",
                    "/spec/rules".into(),
                    None,
                    "An Ingress/HTTPRoute in this namespace has an unreadable backend; ClusterIP exposure cannot be assumed internal.",
                ),
                note: Some("Unreadable Ingress/HTTPRoute backend in same namespace.".into()),
            });
        }
        out
    }

    fn service_signals(
        &self,
        m: &K8sDoc<'_>,
        has_proxy: bool,
        report: &mut ServiceTopology,
        out: &mut Vec<ExposureSignal>,
    ) -> bool {
        let svc_name = m.doc["metadata"]["name"].as_str().unwrap_or("");
        let ns = k8s_namespace(m.doc);
        let mut exposed_public = false;
        if let Some(ev_list) =
            self.ingress_targets
                .get(&(m.bundle.to_string(), ns.into(), svc_name.into()))
        {
            exposed_public = true;
            let kind = if has_proxy {
                SignalKind::EdgeDmz
            } else {
                SignalKind::PublicInternet
            };
            for ev in ev_list {
                out.push(ExposureSignal {
                    kind,
                    evidence: ev.clone(),
                    note: None,
                });
            }
        }
        exposed_public | self.service_type_signal(m, svc_name, has_proxy, report, out)
    }

    fn service_type_signal(
        &self,
        m: &K8sDoc<'_>,
        svc_name: &str,
        has_proxy: bool,
        report: &mut ServiceTopology,
        out: &mut Vec<ExposureSignal>,
    ) -> bool {
        let svc_type = m.doc["spec"]["type"].as_str().unwrap_or("ClusterIP");
        if svc_type.contains(['$', '{']) {
            return Self::unknown_service_type(
                m,
                svc_name,
                "Interpolated Kubernetes Service spec.type.",
                report,
                out,
            );
        }
        let push = |out: &mut Vec<ExposureSignal>, kind, ptr: &str, desc: String| {
            out.push(ExposureSignal {
                kind,
                evidence: make_evidence(m.file, ptr.into(), None, &desc),
                note: None,
            });
        };
        match svc_type {
            "LoadBalancer" if is_internal_k8s_lb(m.doc) => {
                push(
                    out,
                    SignalKind::InternalService,
                    "/metadata/annotations",
                    "Kubernetes LoadBalancer annotated as internal-only.".into(),
                );
                false
            }
            "LoadBalancer" | "NodePort" => {
                let kind = if has_proxy {
                    SignalKind::EdgeDmz
                } else {
                    SignalKind::PublicInternet
                };
                push(
                    out,
                    kind,
                    "/spec/type",
                    format!(
                        "Kubernetes Service `{svc_name}` of type `{svc_type}` exposes workload."
                    ),
                );
                true
            }
            "ClusterIP" | "ExternalName" => {
                push(
                    out,
                    SignalKind::InternalService,
                    "/spec/type",
                    format!(
                        "Kubernetes Service `{svc_name}` of type `{svc_type}` is cluster-internal."
                    ),
                );
                false
            }
            other => Self::unknown_service_type(
                m,
                svc_name,
                &format!("Unrecognized Kubernetes Service type `{other}`."),
                report,
                out,
            ),
        }
    }

    fn unknown_service_type(
        m: &K8sDoc<'_>,
        svc_name: &str,
        desc: &str,
        report: &mut ServiceTopology,
        out: &mut Vec<ExposureSignal>,
    ) -> bool {
        record_gap(
            report,
            m.file,
            Some(svc_name),
            format!("Kubernetes Service `{svc_name}`: {desc} Exposure is unknown."),
        );
        out.push(ExposureSignal {
            kind: SignalKind::UnknownExposure,
            evidence: make_evidence(m.file, "/spec/type".into(), None, desc),
            note: Some(desc.into()),
        });
        false
    }
}

fn k8s_namespace(doc: &Value) -> &str {
    doc["metadata"]["namespace"].as_str().unwrap_or("default")
}

fn k8s_service_selects(doc: &Value, pod_labels: &BTreeMap<String, String>) -> bool {
    let Some(sel) = doc["spec"]["selector"].as_mapping() else {
        return false;
    };
    !sel.is_empty()
        && sel.iter().all(|(k, v)| {
            k.as_str()
                .zip(v.as_str())
                .is_some_and(|(k, v)| pod_labels.get(k).map(String::as_str) == Some(v))
        })
}

fn k8s_netpol_selects(doc: &Value, pod_labels: &BTreeMap<String, String>) -> bool {
    let Some(sel) = doc["spec"]["podSelector"].as_mapping() else {
        return false;
    };
    if sel.is_empty() {
        return true;
    }
    let Some(match_labels) = doc["spec"]["podSelector"]["matchLabels"].as_mapping() else {
        return false;
    };
    !match_labels.is_empty()
        && match_labels.iter().all(|(k, v)| {
            k.as_str()
                .zip(v.as_str())
                .is_some_and(|(k, v)| pod_labels.get(k).map(String::as_str) == Some(v))
        })
}

fn is_internal_k8s_lb(doc: &Value) -> bool {
    let Some(ann) = doc["metadata"]["annotations"].as_mapping() else {
        return false;
    };
    ann.iter().any(|(k, v)| {
        let Some((k, v)) = k.as_str().zip(v.as_str()) else {
            return false;
        };
        let kl = k.to_ascii_lowercase();
        let vl = v.trim().to_ascii_lowercase();
        INTERNAL_LB_ANNOTATIONS
            .iter()
            .any(|(ak, av)| kl == *ak && vl == *av)
    })
}

fn escape_ptr(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// Computes `report.trust_boundaries.zones` and `summary` from services,
/// datastores, and deployment exposure signals.
pub(super) fn augment(report: &mut ServiceTopology, deployments: &[DeploymentExposure<'_>]) {
    if report.services.is_empty()
        && report.datastores.nodes.is_empty()
        && report.trust_boundaries.diagnostics.is_empty()
    {
        return;
    }
    let by_id: BTreeMap<&str, &DeploymentExposure<'_>> =
        deployments.iter().map(|d| (d.id, d)).collect();
    let datastore_ids: BTreeSet<&str> = report
        .datastores
        .nodes
        .iter()
        .flat_map(|n| std::iter::once(n.id.as_str()).chain(n.service.as_deref()))
        .collect();

    let mut zones: BTreeMap<String, ServiceTrustZone> = BTreeMap::new();
    for ds in &report.datastores.nodes {
        let dep = ds
            .service
            .as_deref()
            .and_then(|s| by_id.get(s).copied())
            .or_else(|| by_id.get(ds.id.as_str()).copied());
        let entry = resolve_datastore(&ds.id, dep);
        zones.insert(ds.id.clone(), entry);
    }
    for svc in &report.services {
        if datastore_ids.contains(svc.id.as_str()) {
            continue;
        }
        let dep = by_id.get(svc.id.as_str()).copied();
        let entry = resolve_service(&svc.id, dep);
        zones.insert(svc.id.clone(), entry);
    }
    report.trust_boundaries.zones = zones.into_values().collect();
    report.trust_boundaries.diagnostics.sort();
    report.trust_boundaries.diagnostics.dedup();
    report.trust_boundaries.recompute_summary();
}

fn resolve_datastore(id: &str, dep: Option<&DeploymentExposure<'_>>) -> ServiceTrustZone {
    let Some(dep) = dep else {
        return ServiceTrustZone {
            service: id.to_string(),
            zone: TrustZone::Datastore,
            datastore_exposure: Some(DatastoreExposure::Unknown),
            evidence: Vec::new(),
            note: Some(
                "No static deployment manifest found for datastore; exposure is unknown.".into(),
            ),
        };
    };
    let exposure = if has_signal(dep, SignalKind::PublicInternet) {
        DatastoreExposure::Public
    } else if has_signal(dep, SignalKind::UnknownExposure) {
        DatastoreExposure::Unknown
    } else if has_signal(dep, SignalKind::LoopbackOnly) {
        DatastoreExposure::Loopback
    } else if has_signal(dep, SignalKind::InternalService) {
        DatastoreExposure::Internal
    } else {
        DatastoreExposure::Unknown
    };
    let (evidence, note) = collect_evidence(dep);
    ServiceTrustZone {
        service: id.to_string(),
        zone: TrustZone::Datastore,
        datastore_exposure: Some(exposure),
        evidence,
        note,
    }
}

fn resolve_service(id: &str, dep: Option<&DeploymentExposure<'_>>) -> ServiceTrustZone {
    let Some(dep) = dep.filter(|d| d.has_deployment_manifest) else {
        return ServiceTrustZone {
            service: id.to_string(),
            zone: TrustZone::Unknown,
            datastore_exposure: None,
            evidence: Vec::new(),
            note: Some("No static deployment manifest found; exposure is unknown.".into()),
        };
    };
    let zone = if has_signal(dep, SignalKind::EdgeDmz) {
        TrustZone::EdgeDmz
    } else if has_signal(dep, SignalKind::UnknownExposure) {
        TrustZone::Unknown
    } else if has_signal(dep, SignalKind::PublicInternet) {
        TrustZone::PublicInternet
    } else if has_signal(dep, SignalKind::InternalService)
        || has_signal(dep, SignalKind::LoopbackOnly)
    {
        TrustZone::InternalService
    } else {
        TrustZone::Unknown
    };
    let (evidence, mut note) = collect_evidence(dep);
    if zone == TrustZone::Unknown && note.is_none() {
        note = Some("No positive exposure or isolation evidence in deployment manifest.".into());
    }
    ServiceTrustZone {
        service: id.to_string(),
        zone,
        datastore_exposure: None,
        evidence,
        note,
    }
}

fn has_signal(dep: &DeploymentExposure<'_>, kind: SignalKind) -> bool {
    dep.exposure.iter().any(|s| s.kind == kind)
}

fn collect_evidence(dep: &DeploymentExposure<'_>) -> (Vec<ServiceEvidence>, Option<String>) {
    let mut evidence: Vec<ServiceEvidence> = dep
        .exposure
        .iter()
        .map(|s| {
            let mut ev = s.evidence.clone();
            if ev.file.is_empty() {
                ev.file = dep.file.to_string();
            }
            ev
        })
        .collect();
    evidence.sort();
    evidence.dedup();
    let note = dep.exposure.iter().find_map(|s| s.note.clone());
    (evidence, note)
}
