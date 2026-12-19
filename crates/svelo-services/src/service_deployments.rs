//! Bounded static deployment declarations. Never contacts a cluster or executes interpolation;
//! Helm charts and Kustomize overlays are rendered only after opt-in (`manifest_render`).
use super::manifest_render::{self as render, Tools};
use super::service_datastore_settings::{self as datastores, Settings};
use super::service_datastore_unread as unread;
use super::service_trust_boundaries::{
    ComposeFileIndex, DeploymentExposure, ExposureSignal, K8sDoc, K8sExposureIndex,
};
use serde::Deserialize;
use serde_yaml_ng::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path},
};
use svelo_core::CanonicalPath;
use svelo_core::yaml_limit::too_many_flow_bytes;
use svelo_core::{
    Service, ServiceDependency, ServiceDependencyKind as Kind, ServiceEvidence, ServiceProject,
    ServiceTopology,
};
use svelo_flow_common::support::{diagnostic, relative};

#[derive(Clone, Default)]
pub(super) struct Deployment {
    pub id: String,
    pub scope: String,
    pub file: String,
    pub env: BTreeMap<String, String>,
    /// Evidence for endpoint values declared outside the deployment, e.g. in a ConfigMap.
    pub origins: BTreeMap<String, Vec<ServiceEvidence>>,
    pub aliases: BTreeSet<String>,
    /// Container images with their pointers, for datastore detection.
    pub images: Vec<(String, String)>,
    /// Datastore settings; values stay in memory and are parsed by `service_datastores`.
    pub datastore_env: Settings,
    /// A datastore declared as a managed resource (Terraform): its engine, if literal, and evidence.
    pub store: Option<(Option<&'static str>, ServiceEvidence)>,
    /// Datastores referenced by resource address (Terraform): datastore id and evidence.
    pub store_links: Vec<(String, ServiceEvidence)>,
    /// Static trust-boundary and exposure signals from Compose/K8s/Terraform (ADR 0033).
    pub exposure: Vec<ExposureSignal>,
    /// True when this deployment came from an explicit static deployment manifest.
    pub has_deployment_manifest: bool,
}
pub(super) fn read(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    if relative
        .components()
        .any(|p| !matches!(p, Component::Normal(_)))
    {
        return None;
    }
    svelo_flow_common::project_files::read_manifest(root, relative).ok()
}
pub(super) fn endpoint_key(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    ![
        "SECRET",
        "PASSWORD",
        "TOKEN",
        "CREDENTIAL",
        "PRIVATE",
        "KEY",
    ]
    .iter()
    .any(|x| k.contains(x))
        && ["ADDR", "HOST", "URL", "URI", "ENDPOINT", "BROKER", "PORT"]
            .iter()
            .any(|x| k.contains(x))
}
fn public_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 512
        && !value.contains('@')
        && !value.contains("$(")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/+${}?=".contains(&b))
}
fn defaults(root: &Path, base: &Path) -> BTreeMap<String, String> {
    read(root, &base.join(".env"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (k, v) = line.trim().split_once('=')?;
            let v = v.trim().trim_matches(['\'', '"']);
            ((endpoint_key(k) || k.ends_with("_DOCKERFILE")) && public_value(v))
                .then(|| (k.to_owned(), v.to_owned()))
        })
        .collect()
}
fn expand(value: &str, vars: &BTreeMap<String, String>) -> Option<String> {
    let mut result = value.to_owned();
    for _ in 0..8 {
        let Some(at) = result.find("${") else {
            return public_value(&result).then_some(result);
        };
        let end = at + result[at..].find('}')?;
        let key = &result[at + 2..end];
        let (key, fallback) = key
            .split_once(":-")
            .map_or((key, None), |(k, v)| (k, Some(v)));
        let replacement = vars.get(key).map(String::as_str).or(fallback)?.to_owned();
        result.replace_range(at..=end, &replacement);
        if result.len() > 1024 {
            return None;
        }
    }
    None
}
pub(super) fn host(value: &str) -> Option<String> {
    if !public_value(value) || value.contains('$') {
        return None;
    }
    let value = value.split_once("://").map_or(value, |(_, v)| v);
    let host = value.split([':', '/', '?', '#']).next()?;
    (!host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
    .then(|| host.to_ascii_lowercase())
}
pub(super) fn proof(file: &str, pointer: &str, description: &str) -> ServiceEvidence {
    ServiceEvidence {
        file: file.into(),
        pointer: pointer.into(),
        line: None,
        description: description.into(),
    }
}
pub(super) fn add(
    report: &mut ServiceTopology,
    from: &str,
    to: &str,
    kind: Kind,
    evidence: Vec<ServiceEvidence>,
) {
    if from == to {
        return;
    }
    if let Some(e) = report
        .dependencies
        .iter_mut()
        .find(|e| e.from == from && e.to == to && e.kind == kind)
    {
        e.evidence.extend(evidence);
        e.evidence.sort();
        e.evidence.dedup();
    } else {
        report.dependencies.push(ServiceDependency {
            from: from.into(),
            to: to.into(),
            kind,
            evidence,
        });
    }
}
pub(super) fn project_for(report: &ServiceTopology, image: &str, name: &str) -> Option<String> {
    let image = image
        .rsplit('/')
        .next()
        .unwrap_or(image)
        .split([':', '@'])
        .next()
        .unwrap_or("");
    let candidates: Vec<_> = report
        .projects
        .iter()
        .filter(|p| {
            !matches!(p.kind.as_str(), "workspace" | "tooling")
                && (p.name == image
                    || Path::new(&p.path).file_name().and_then(|p| p.to_str()) == Some(image)
                    || p.name == name)
        })
        .collect();
    (candidates.len() == 1).then(|| candidates[0].id.clone())
}
pub(super) fn yaml(root: &Path, file: &str, report: &mut ServiceTopology) -> Vec<Value> {
    // libyaml reads nested flow collections in quadratic time: over the limit the file is not parsed.
    let Some(text) = read(root, &root.join(file)).filter(|t| !too_many_flow_bytes(t)) else {
        diagnostic(
            report,
            file,
            None,
            "YAML deployment input could not be read within the safe file limits.",
        );
        return vec![];
    };
    let mut result = Vec::new();
    for doc in serde_yaml_ng::Deserializer::from_str(&text).take(2000) {
        match Value::deserialize(doc) {
            Ok(value) => result.push(value),
            Err(_) => {
                diagnostic(
                    report,
                    file,
                    None,
                    "YAML is malformed or is an unrendered template; deployment coverage is incomplete. Templates are not executed.",
                );
                break;
            }
        }
    }
    result
}
fn string(v: &Value) -> Option<&str> {
    v.as_str()
}
fn labels(v: &Value) -> BTreeMap<String, String> {
    v.as_mapping()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.as_str()?.into(), v.as_str()?.into())))
        .collect()
}
const KUBERNETES: &str = "kubernetes:";
const CONFIG_MAP_EVIDENCE: &str = "Declared endpoint from a ConfigMap of the same manifest directory and namespace maps to a service in this deployment scope. No Secret, cluster or runtime traffic read.";
/// Evidence for a value read from a ConfigMap: the workload reference and the `data` key.
fn config_map_origin(workload: &str, via: &str, file: &str, key: &str) -> Vec<ServiceEvidence> {
    let key = key.replace('~', "~0").replace('/', "~1");
    vec![
        proof(workload, via, CONFIG_MAP_EVIDENCE),
        proof(file, &format!("/data/{key}"), CONFIG_MAP_EVIDENCE),
    ]
}
/// Endpoint environment of one workload and the evidence of values taken from ConfigMaps.
#[derive(Default)]
pub(super) struct Env {
    pub values: BTreeMap<String, String>,
    pub origins: BTreeMap<String, Vec<ServiceEvidence>>,
    pub datastore: Settings,
}
impl Env {
    /// Keeps only public endpoint values; a later entry replaces an earlier one.
    /// Datastore settings are kept separately for `service_datastores`.
    pub(super) fn insert(&mut self, key: String, value: &str, origin: Vec<ServiceEvidence>) {
        self.origins.remove(&key);
        self.datastore.remove(&key);
        if unread::relevant(&key, value) {
            self.datastore
                .insert(key.clone(), (value.into(), origin.clone()));
        }
        if !(endpoint_key(&key) && public_value(value) && !value.contains('$')) {
            self.values.remove(&key);
            return;
        }
        self.values.insert(key.clone(), value.into());
        if !origin.is_empty() {
            self.origins.insert(key, origin);
        }
    }
}
const DEFAULT_NAMESPACE: &str = "default";
const WORKLOAD_KINDS: [&str; 6] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "Pod",
];
const LINK_EVIDENCE: &str = "Declared endpoint maps to a service in the same deployment scope. Local public defaults only; no process environment, credentials or runtime traffic read.";
/// Resolves an environment value, falling back to the local `.env` default for its key.
fn resolve(key: &str, value: Option<&str>, vars: &BTreeMap<String, String>) -> Option<String> {
    value
        .or_else(|| vars.get(key).map(String::as_str))
        .and_then(|v| expand(v, vars))
}
/// Endpoint-like Compose `environment` entries, in mapping or `KEY=value` list form.
fn compose_env(raw: &Value, vars: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (k, v) in raw.as_mapping().into_iter().flatten() {
        if let Some(k) = k.as_str().filter(|k| endpoint_key(k))
            && let Some(v) = resolve(k, v.as_str(), vars)
        {
            env.insert(k.into(), v);
        }
    }
    for entry in raw.as_sequence().into_iter().flatten().filter_map(string) {
        let (k, v) = entry
            .split_once('=')
            .map_or((entry, None), |(k, v)| (k, Some(v)));
        if endpoint_key(k)
            && let Some(v) = resolve(k, v, vars)
        {
            env.insert(k.into(), v);
        }
    }
    env
}
/// Datastore settings of a Compose `environment`, in mapping or `KEY=value` list form.
/// Interpolation is expanded only from local public defaults; otherwise the raw value
/// is kept so that literal parts (e.g. the host next to an interpolated password) remain.
fn compose_datastore_env(raw: &Value, vars: &BTreeMap<String, String>) -> Settings {
    let mut entries: Vec<(String, Option<String>)> = Vec::new();
    for (k, v) in raw.as_mapping().into_iter().flatten() {
        if let Some(k) = k.as_str() {
            let v = match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            entries.push((k.into(), v));
        }
    }
    for entry in raw.as_sequence().into_iter().flatten().filter_map(string) {
        let (k, v) = entry
            .split_once('=')
            .map_or((entry, None), |(k, v)| (k, Some(v.to_owned())));
        entries.push((k.into(), v));
    }
    let mut env = Settings::new();
    for (key, value) in entries {
        let Some(value) = value.or_else(|| vars.get(&key).cloned()) else {
            continue;
        };
        let value = if value.contains('$') {
            expand(&value, vars).unwrap_or(value)
        } else {
            value
        };
        if unread::relevant(&key, &value) {
            env.insert(key, (value, Vec::new()));
        }
    }
    env
}
/// The deepest non-root source project containing `path`, unless another is equally deep.
fn enclosing_project(projects: &[ServiceProject], root: &Path, path: &Path) -> Option<String> {
    let mut candidates: Vec<_> = projects
        .iter()
        .filter(|p| {
            !matches!(p.kind.as_str(), "workspace" | "tooling")
                && p.path != "."
                && path.starts_with(root.join(&p.path))
        })
        .collect();
    candidates.sort_by_key(|p| std::cmp::Reverse(p.path.len()));
    candidates
        .first()
        .filter(|p| {
            candidates
                .get(1)
                .is_none_or(|q| q.path.len() < p.path.len())
        })
        .map(|p| p.id.clone())
}
fn is_yaml_file(entry: &ignore::DirEntry) -> bool {
    entry.file_type().is_some_and(|t| t.is_file())
        && matches!(
            entry.path().extension().and_then(|e| e.to_str()),
            Some("yaml" | "yml")
        )
}
/// One Kubernetes document with its evidence file and deployment scope directory.
pub(super) struct Manifest {
    pub file: String,
    /// The manifest directory, or the chart or overlay directory of a rendered document.
    pub bundle: String,
    pub doc: Value,
}
/// Adds a manifest document, flattening the items of a Kubernetes `List`.
/// Secrets are dropped unread.
pub(super) fn push_document(documents: &mut Vec<Manifest>, file: &str, bundle: &str, doc: Value) {
    let items = match doc["kind"].as_str() {
        Some("List") => doc["items"].as_sequence().cloned().unwrap_or_default(),
        _ => vec![doc],
    };
    for doc in items {
        if doc["kind"].as_str() != Some("Secret") {
            documents.push(Manifest {
                file: file.to_owned(),
                bundle: bundle.to_owned(),
                doc,
            });
        }
    }
}
impl Deployment {
    pub(super) fn exposure_view(&self) -> DeploymentExposure<'_> {
        DeploymentExposure {
            id: &self.id,
            file: &self.file,
            has_deployment_manifest: self.has_deployment_manifest,
            exposure: &self.exposure,
        }
    }
    /// Pointer to the environment entry that declares `key`.
    pub(super) fn pointer(&self, key: &str) -> String {
        if self.scope.starts_with(KUBERNETES) {
            return format!("/spec/template/spec/containers/env/{key}");
        }
        let service = self
            .id
            .rsplit("::")
            .next()
            .unwrap_or("")
            .replace('~', "~0")
            .replace('/', "~1");
        format!("/services/{service}/environment/{key}")
    }
}
/// One statically named Kubernetes workload and the deployment scope it belongs to.
struct Workload<'d> {
    file: &'d str,
    bundle: &'d str,
    name: &'d str,
    namespace: &'d str,
    scope: String,
    id: String,
    pod: &'d Value,
}
impl<'d> Workload<'d> {
    fn parse(manifest: &'d Manifest) -> Option<Self> {
        let (file, bundle, doc) = (&manifest.file, &manifest.bundle, &manifest.doc);
        let kind = doc["kind"]
            .as_str()
            .filter(|kind| WORKLOAD_KINDS.contains(kind))?;
        let name = doc["metadata"]["name"].as_str()?;
        let namespace = doc["metadata"]["namespace"]
            .as_str()
            .unwrap_or(DEFAULT_NAMESPACE);
        if name.contains(['$', '{']) || namespace.contains(['$', '{']) {
            return None;
        }
        let pod = match kind {
            "Pod" => doc,
            "CronJob" => &doc["spec"]["jobTemplate"]["spec"]["template"],
            _ => &doc["spec"]["template"],
        };
        let scope = format!("{KUBERNETES}{bundle}:{namespace}");
        let id = format!("{scope}:{kind}:{name}");
        Some(Self {
            file,
            bundle,
            name,
            namespace,
            scope,
            id,
            pod,
        })
    }
    /// Cluster hostnames of the Services that select this workload's pod labels.
    fn aliases(&self, documents: &[Manifest]) -> BTreeSet<String> {
        let pod_labels = labels(&self.pod["metadata"]["labels"]);
        let namespace = self.namespace;
        let mut aliases = BTreeSet::new();
        for service in documents {
            if let Some(host) = self.selecting_service(service, &pod_labels) {
                aliases.extend([
                    host.to_lowercase(),
                    format!("{host}.{namespace}"),
                    format!("{host}.{namespace}.svc"),
                    format!("{host}.{namespace}.svc.cluster.local"),
                ]);
            }
        }
        aliases
    }
    /// The file and `data` of the one ConfigMap `name` in the same bundle and namespace.
    /// Differing declarations under that name are ambiguous and resolve to nothing.
    fn config_map<'v>(
        &self,
        documents: &'v [Manifest],
        name: &str,
    ) -> Option<(&'v str, &'v Value)> {
        let mut found = documents.iter().filter(|m| {
            self.same_bundle(m)
                && m.doc["kind"].as_str() == Some("ConfigMap")
                && m.doc["metadata"]["name"].as_str() == Some(name)
        });
        let first = found.next()?;
        found
            .all(|other| other.doc == first.doc)
            .then_some((first.file.as_str(), &first.doc["data"]))
    }
    fn same_bundle(&self, manifest: &Manifest) -> bool {
        manifest.bundle == self.bundle
            && manifest.doc["metadata"]["namespace"]
                .as_str()
                .unwrap_or(DEFAULT_NAMESPACE)
                == self.namespace
    }
    /// The name of `service` if it is a Service in the same bundle and namespace whose
    /// non-empty selector matches `pod_labels`.
    fn selecting_service<'v>(
        &self,
        manifest: &'v Manifest,
        pod_labels: &BTreeMap<String, String>,
    ) -> Option<&'v str> {
        let service = &manifest.doc;
        if !self.same_bundle(manifest) || service["kind"].as_str() != Some("Service") {
            return None;
        }
        let selector = labels(&service["spec"]["selector"]);
        if selector.is_empty() || !selector.iter().all(|(k, v)| pod_labels.get(k) == Some(v)) {
            return None;
        }
        service["metadata"]["name"].as_str()
    }
}
/// Shared state while deriving deployments: Compose services first, then Kubernetes workloads.
struct Deployments<'a> {
    root: &'a Path,
    report: &'a mut ServiceTopology,
    out: Vec<Deployment>,
    /// Evidence file of rendered documents -> how they were rendered.
    rendered: BTreeMap<String, String>,
}
impl Deployments<'_> {
    fn compose_file(&mut self, file: &str) {
        let base = self.root.join(file).parent().unwrap().to_path_buf();
        let vars = defaults(self.root, &base);
        let raw_text = read(self.root, &self.root.join(file)).unwrap_or_default();
        for mut doc in yaml(self.root, file, self.report) {
            let _ = doc.apply_merge();
            let index = ComposeFileIndex::build(&raw_text, &doc);
            for (key, value) in doc["services"].as_mapping().into_iter().flatten() {
                if let Some(name) = key.as_str() {
                    self.compose_service(file, name, value, &vars, &index);
                }
            }
        }
    }
    fn compose_service(
        &mut self,
        file: &str,
        name: &str,
        value: &Value,
        vars: &BTreeMap<String, String>,
        index: &ComposeFileIndex,
    ) {
        let id = format!("{file}::{name}");
        let Some(index_pos) = self.report.services.iter().position(|s| s.id == id) else {
            return;
        };
        if let Some(project) = self.dockerfile_project(index_pos, value, vars) {
            self.report.services[index_pos].project = Some(project);
        }
        let service = &self.report.services[index_pos];
        if service.project.is_none() && service.build_context.is_none() {
            self.infer_project_by_name(index_pos, file, name);
        }
        let images = value["image"]
            .as_str()
            .map(|image| {
                let service = name.replace('~', "~0").replace('/', "~1");
                (format!("/services/{service}/image"), image.to_owned())
            })
            .into_iter()
            .collect();
        let exposure = index.signals(file, name, value, self.report);
        self.out.push(Deployment {
            id,
            scope: file.to_owned(),
            file: file.to_owned(),
            env: compose_env(&value["environment"], vars),
            origins: BTreeMap::new(),
            aliases: BTreeSet::from([name.to_ascii_lowercase()]),
            images,
            datastore_env: compose_datastore_env(&value["environment"], vars),
            exposure,
            has_deployment_manifest: true,
            ..Default::default()
        });
    }
    /// The source project holding the service's readable, in-root Dockerfile.
    fn dockerfile_project(
        &self,
        index: usize,
        value: &Value,
        vars: &BTreeMap<String, String>,
    ) -> Option<String> {
        let dockerfile = value["build"]["dockerfile"]
            .as_str()
            .and_then(|s| expand(s, vars))?;
        let context = self.report.services[index].build_context.as_ref()?;
        let path = self.root.join(context).join(&dockerfile).canonical().ok()?;
        if !path.starts_with(self.root) || read(self.root, &path).is_none() {
            return None;
        }
        enclosing_project(&self.report.projects, self.root, &path)
    }
    fn infer_project_by_name(&mut self, index: usize, file: &str, name: &str) {
        let candidates: Vec<_> = self
            .report
            .projects
            .iter()
            .filter(|p| p.kind == "application" && p.name == name)
            .map(|p| p.id.clone())
            .collect();
        if candidates.len() == 1 {
            self.report.services[index].project = Some(candidates[0].clone());
            diagnostic(
                self.report,
                file,
                Some(name),
                "Source navigation is inferred from a unique application/service name match; image contents are not verified.",
            );
        }
    }
    /// Non-Compose YAML documents within the discovery input limits. Files that a
    /// rendered chart or overlay consumes are taken only from its rendered output.
    fn manifests(
        &mut self,
        discovery: &svelo_flow_common::support::Discovery,
        tools: &Tools,
    ) -> Vec<Manifest> {
        let mut files = Vec::new();
        let mut sources = Vec::new();
        for entry in discovery.walk(self.root).take(50_000).flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let file = relative(self.root, entry.path());
            if render::is_source(&file) {
                sources.push(file.clone());
            }
            if is_yaml_file(&entry) && !self.report.compose_files.contains(&file) {
                files.push((
                    file,
                    entry.metadata().map(|m| m.len() as usize).unwrap_or(0),
                ));
            }
        }
        let renders = render::render(self.root, self.report, &sources, tools);
        let mut documents = Vec::new();
        let mut budget = 0usize;
        for (file, size) in files {
            if renders.iter().any(|r| r.covers(&file)) {
                continue;
            }
            budget += size;
            if budget > 32_000_000 || documents.len() >= 2000 {
                diagnostic(
                    self.report,
                    &file,
                    None,
                    "Deployment discovery input limit reached.",
                );
                break;
            }
            let bundle = Path::new(&file)
                .parent()
                .and_then(Path::to_str)
                .unwrap_or("")
                .to_owned();
            for doc in yaml(self.root, &file, self.report) {
                push_document(&mut documents, &file, &bundle, doc);
            }
        }
        for render in renders {
            for (file, doc) in render.documents {
                self.rendered.insert(file.clone(), render.note.clone());
                push_document(&mut documents, &file, &render.bundle, doc);
            }
        }
        documents
    }
    fn workloads(&mut self, documents: &[Manifest]) {
        let k8s_docs: Vec<K8sDoc<'_>> = documents
            .iter()
            .map(|m| K8sDoc {
                file: &m.file,
                bundle: &m.bundle,
                doc: &m.doc,
            })
            .collect();
        let k8s_exposure = K8sExposureIndex::build(k8s_docs, self.report);
        let mut seen = BTreeMap::new();
        for manifest in documents {
            if let Some(workload) = Workload::parse(manifest) {
                self.workload(
                    &workload,
                    &manifest.doc,
                    documents,
                    &k8s_exposure,
                    &mut seen,
                );
            }
        }
    }
    fn workload(
        &mut self,
        workload: &Workload,
        doc: &Value,
        documents: &[Manifest],
        k8s_exposure: &K8sExposureIndex<'_>,
        seen: &mut BTreeMap<String, Value>,
    ) {
        // Repeated manifests may be variants: only identical declarations are merged.
        if let Some(previous) = seen.get(&workload.id) {
            if previous != doc {
                diagnostic(
                    self.report,
                    workload.file,
                    None,
                    "Conflicting Kubernetes workload variants; environment from these variants is not merged.",
                );
                self.out.retain(|d| d.id != workload.id);
            }
            return;
        }
        seen.insert(workload.id.clone(), doc.clone());
        let containers = workload.pod["spec"]["containers"]
            .as_sequence()
            .cloned()
            .unwrap_or_default();
        self.register(workload, &containers);
        let env = self.workload_env(workload, &containers, documents);
        let images: Vec<(String, String)> = containers
            .iter()
            .filter_map(|c| c["image"].as_str())
            .map(|image| {
                (
                    "/spec/template/spec/containers/image".to_owned(),
                    image.to_owned(),
                )
            })
            .collect();
        let pod_labels = labels(&workload.pod["metadata"]["labels"]);
        let exposure = k8s_exposure.signals(
            workload.bundle,
            workload.namespace,
            &pod_labels,
            &images,
            self.report,
        );
        self.out.push(Deployment {
            id: workload.id.clone(),
            scope: workload.scope.clone(),
            file: workload.file.to_owned(),
            env: env.values,
            origins: env.origins,
            aliases: workload.aliases(documents),
            images,
            datastore_env: env.datastore,
            exposure,
            has_deployment_manifest: true,
            ..Default::default()
        });
    }
    /// Adds the workload as a service unless it is already known.
    fn register(&mut self, workload: &Workload, containers: &[Value]) {
        let project = match containers {
            [container] => project_for(
                self.report,
                container["image"].as_str().unwrap_or(""),
                workload.name,
            ),
            _ => None,
        };
        if !self.report.services.iter().any(|s| s.id == workload.id) {
            self.report.services.push(Service {
                id: workload.id.clone(),
                name: workload.name.into(),
                compose_file: workload.file.into(),
                build_context: None,
                networks: vec![workload.scope.clone()],
                profiles: vec![],
                project,
            });
        }
    }
    /// Literal, public endpoint values, also from ConfigMaps of the same bundle and
    /// namespace. Secrets and other unresolved references are diagnosed, never read.
    /// `env` entries override `envFrom`, as in Kubernetes.
    fn workload_env(
        &mut self,
        workload: &Workload,
        containers: &[Value],
        documents: &[Manifest],
    ) -> Env {
        let mut env = Env::default();
        for container in containers {
            for source in container["envFrom"].as_sequence().into_iter().flatten() {
                self.env_from(workload, source, documents, &mut env);
            }
            for entry in container["env"].as_sequence().into_iter().flatten() {
                self.env_entry(workload, entry, documents, &mut env);
            }
        }
        env
    }
    /// All keys of an `envFrom` ConfigMap, each with an optional `prefix`.
    fn env_from(
        &mut self,
        workload: &Workload,
        source: &Value,
        documents: &[Manifest],
        env: &mut Env,
    ) {
        let found = source["configMapRef"]["name"]
            .as_str()
            .and_then(|name| workload.config_map(documents, name));
        let Some((file, data)) = found else {
            self.unresolved(workload, "Kubernetes envFrom is unresolved; only ConfigMaps declared in the same manifest directory and namespace are loaded, Secrets are never read.");
            return;
        };
        let prefix = source["prefix"].as_str().unwrap_or("");
        let entries = data.as_mapping().into_iter().flatten();
        for (k, v) in entries.filter_map(|(k, v)| k.as_str().zip(v.as_str())) {
            let via = "/spec/template/spec/containers/envFrom";
            env.insert(
                format!("{prefix}{k}"),
                v,
                config_map_origin(workload.file, via, file, k),
            );
        }
    }
    /// One `env` entry: a literal `value` or a `configMapKeyRef`.
    fn env_entry(
        &mut self,
        workload: &Workload,
        entry: &Value,
        documents: &[Manifest],
        env: &mut Env,
    ) {
        let Some(name) = entry["name"].as_str() else {
            return;
        };
        if let Some(value) = entry["value"].as_str() {
            env.insert(name.into(), value, vec![]);
            return;
        }
        if entry["valueFrom"].is_null() {
            return;
        }
        let reference = &entry["valueFrom"]["configMapKeyRef"];
        let found = reference["name"]
            .as_str()
            .zip(reference["key"].as_str())
            .and_then(|(map, key)| {
                let (file, data) = workload.config_map(documents, map)?;
                Some((file, key, data[key].as_str()?))
            });
        let Some((file, key, value)) = found else {
            env.datastore.remove(name);
            if !entry["valueFrom"]["secretKeyRef"].is_null() && datastores::setting_name(name) {
                self.unresolved(
                    workload,
                    &format!("Datastore setting {name} comes from a Secret, which is never read; this datastore reference is unknown."),
                );
            }
            self.unresolved(workload, "Kubernetes valueFrom is unresolved; only ConfigMap keys declared in the same manifest directory and namespace are loaded, Secrets are never read.");
            return;
        };
        let via = format!("/spec/template/spec/containers/env/{name}");
        env.insert(
            name.into(),
            value,
            config_map_origin(workload.file, &via, file, key),
        );
    }
    fn unresolved(&mut self, workload: &Workload, message: &str) {
        diagnostic(self.report, workload.file, Some(workload.name), message);
    }
    /// Removes project services that a deployment already maps to.
    fn drop_mapped_project_services(&mut self) {
        let mapped: BTreeSet<_> = self
            .report
            .services
            .iter()
            .filter(|s| s.id != s.project.as_deref().unwrap_or(""))
            .filter_map(|s| s.project.clone())
            .collect();
        self.report
            .services
            .retain(|s| !(s.id == s.project.as_deref().unwrap_or("") && mapped.contains(&s.id)));
    }
    /// An endpoint naming exactly one deployment in the same scope becomes a dependency.
    fn link(&mut self) {
        for d in &self.out {
            for (key, value) in &d.env {
                let Some(host) = host(value) else { continue };
                let targets: Vec<_> = self
                    .out
                    .iter()
                    .filter(|t| t.scope == d.scope && t.aliases.contains(&host))
                    .collect();
                let [target] = targets.as_slice() else {
                    continue;
                };
                let kind = if value.starts_with("http://") || value.starts_with("https://") {
                    Kind::ConfiguredHttp
                } else {
                    Kind::ConfiguredReference
                };
                let evidence = match d.origins.get(key) {
                    Some(origin) => origin.clone(),
                    None => vec![proof(&d.file, &d.pointer(key), LINK_EVIDENCE)],
                };
                add(self.report, &d.id, &target.id, kind, evidence);
            }
        }
    }
}
/// The deployments, including the given Terraform ones, and for evidence files of
/// rendered documents how they were rendered.
#[tracing::instrument(skip_all)]
pub(super) fn augment(
    root: &Path,
    discovery: &svelo_flow_common::support::Discovery,
    report: &mut ServiceTopology,
    tools: &Tools,
    terraform: Vec<Deployment>,
) -> (Vec<Deployment>, BTreeMap<String, String>) {
    let compose_files = report.compose_files.clone();
    let mut deployments = Deployments {
        root,
        report,
        out: Vec::new(),
        rendered: BTreeMap::new(),
    };
    for file in &compose_files {
        deployments.compose_file(file);
    }
    // Workloads and selectors, never Secret reads or cluster queries.
    let documents = deployments.manifests(discovery, tools);
    deployments.workloads(&documents);
    deployments.out.extend(terraform);
    deployments.drop_mapped_project_services();
    deployments.link();
    deployments.report.services.sort_by(|a, b| a.id.cmp(&b.id));
    (deployments.out, deployments.rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_dropped_before_any_reader_sees_them() {
        let text = "kind: Secret\nmetadata: {name: s}\nstringData: {DB_URL: 'postgres://u:hunter2@db/x'}\n---\nkind: List\nitems:\n- {kind: Secret, metadata: {name: t}, data: {A_URL: aHVudGVyMg==}}\n- {kind: ConfigMap, metadata: {name: c}}\n---\nkind: Deployment\nmetadata: {name: web}\n";
        let mut documents = Vec::new();
        for doc in serde_yaml_ng::Deserializer::from_str(text) {
            push_document(
                &mut documents,
                "k.yaml",
                "",
                Value::deserialize(doc).unwrap(),
            );
        }
        let kinds: Vec<_> = documents
            .iter()
            .map(|m| m.doc["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["ConfigMap", "Deployment"]);
    }
}
