//! O(V + E) declarative dependency fitness evaluators (`forbid_dependency`,
//! `allow_only_dependencies`) and shared `NodeAttributes` / `CompiledSelector`
//! indexing (ADR 0032).

use std::collections::{BTreeMap, HashMap, HashSet};

use globset::{Glob, GlobSet, GlobSetBuilder};
use sha2::{Digest, Sha256};
use svelo_core::{
    CustomRule, Finding, FindingKind, FitnessRuleKind, Graph, LayerConfig, NodeId, NodeKind, Ref,
    Severity, StringOrList, SveloError,
};

use crate::layers::layer_assignment;

const MAX_EVIDENCE_REFS: usize = 10;

/// Length-prefixed SHA-256 finding ID: `fitness:<rule_id>:<sha256>`.
pub fn fitness_finding_id(rule_id: &str, kind: FitnessRuleKind, keys: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in [rule_id, kind.as_str()]
        .into_iter()
        .chain(keys.iter().copied())
    {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    format!("fitness:{rule_id}:{:x}", digest.finalize())
}

/// Diagnostic finding emitted when a fitness rule matches zero nodes in the repository.
pub fn fitness_empty_scope_finding(rule_id: &str, detail: &str) -> Finding {
    Finding {
        kind: FindingKind::FitnessRule,
        id: format!("fitness-empty-scope:{rule_id}"),
        severity: Severity::Info,
        message: Some(format!(
            "Rule {rule_id:?} matched zero nodes ({detail}); check glob or pack_mapping."
        )),
        evidence: Vec::new(),
        nodes: Vec::new(),
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

/// Diagnostic finding emitted when required external evidence (compiler or CODEOWNERS)
/// is unavailable for a rule.
pub fn fitness_unmeasured_finding(
    rule_id: &str,
    subject: &str,
    severity: Severity,
    message: String,
    nodes: Vec<String>,
) -> Finding {
    Finding {
        kind: FindingKind::FitnessRule,
        id: format!("fitness-unmeasured:{rule_id}:{subject}"),
        severity,
        message: Some(message),
        evidence: Vec::new(),
        nodes,
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

/// Per-file-node attributes indexed once in O(V) for fitness rule evaluation.
#[derive(Debug, Clone, Default)]
pub struct NodeMeta {
    pub path: String,
    pub layer: Option<String>,
    pub owners: Vec<String>,
    pub service: Option<String>,
}

/// Indexed attributes of every `NodeKind::File` node in a [`Graph`].
#[derive(Debug, Clone, Default)]
pub struct NodeAttributes {
    pub nodes: HashMap<NodeId, NodeMeta>,
    pub sorted_ids: Vec<NodeId>,
    pub ownership_available: bool,
}

impl NodeAttributes {
    /// Index every file node once in O(V) with its normalized path, assigned layer,
    /// CODEOWNERS tokens, and owning service id.
    pub fn build(
        graph: &Graph,
        layers: &[LayerConfig],
        owners: Option<&BTreeMap<String, Vec<String>>>,
        services: Option<&BTreeMap<String, String>>,
    ) -> Result<Self, SveloError> {
        let layer_map = layer_assignment(graph, layers)?;
        let mut nodes = HashMap::with_capacity(graph.nodes.len());
        let mut sorted_ids = Vec::with_capacity(graph.nodes.len());
        for node in &graph.nodes {
            if node.kind != NodeKind::File {
                continue;
            }
            let layer = layer_map
                .get(&node.id)
                .and_then(|&idx| layers.get(idx))
                .map(|cfg| cfg.name.clone());
            let node_owners = owners
                .and_then(|map| map.get(&node.name))
                .cloned()
                .unwrap_or_default();
            let service = services.and_then(|map| map.get(&node.name)).cloned();
            nodes.insert(
                node.id,
                NodeMeta {
                    path: node.name.clone(),
                    layer,
                    owners: node_owners,
                    service,
                },
            );
            sorted_ids.push(node.id);
        }
        sorted_ids.sort_by(|a, b| nodes[a].path.cmp(&nodes[b].path));
        Ok(Self {
            nodes,
            sorted_ids,
            ownership_available: owners.is_some(),
        })
    }
}

/// Compiled selector predicate supporting `path:`, bare globs, `layer:`, `owner:`, `service:`.
#[derive(Debug, Clone, Default)]
pub struct CompiledSelector {
    paths: Option<GlobSet>,
    layers: HashSet<String>,
    owners: HashSet<String>,
    services: Option<GlobSet>,
    uses_owner: bool,
    uses_service: bool,
}

impl CompiledSelector {
    pub fn compile(patterns: &[String]) -> Result<Self, SveloError> {
        let mut path_builder = GlobSetBuilder::new();
        let mut service_builder = GlobSetBuilder::new();
        let (mut has_paths, mut has_services) = (false, false);
        let mut selector = Self::default();
        for raw in patterns {
            selector.add_pattern(
                raw.trim(),
                &mut path_builder,
                &mut service_builder,
                &mut has_paths,
                &mut has_services,
            )?;
        }
        selector.paths = build_optional_globset(path_builder, has_paths)?;
        selector.services = build_optional_globset(service_builder, has_services)?;
        Ok(selector)
    }

    fn add_pattern(
        &mut self,
        trimmed: &str,
        path_builder: &mut GlobSetBuilder,
        service_builder: &mut GlobSetBuilder,
        has_paths: &mut bool,
        has_services: &mut bool,
    ) -> Result<(), SveloError> {
        let Some((prefix, rest)) = trimmed.split_once(':') else {
            path_builder.add(compile_glob(trimmed)?);
            *has_paths = true;
            return Ok(());
        };
        match prefix {
            "path" => {
                path_builder.add(compile_glob(rest)?);
                *has_paths = true;
            }
            "layer" => {
                self.layers.insert(rest.to_string());
            }
            "owner" => {
                self.owners.insert(rest.to_string());
                self.uses_owner = true;
            }
            "service" => {
                service_builder.add(compile_glob(rest)?);
                *has_services = true;
                self.uses_service = true;
            }
            "table" => {}
            other => {
                return Err(SveloError::Config(format!(
                    "unknown selector prefix '{other}:'"
                )));
            }
        }
        Ok(())
    }

    pub fn matches(&self, meta: &NodeMeta) -> bool {
        if self
            .paths
            .as_ref()
            .is_some_and(|set| set.is_match(&meta.path))
        {
            return true;
        }
        if meta
            .layer
            .as_deref()
            .is_some_and(|layer| self.layers.contains(layer))
        {
            return true;
        }
        if meta.owners.iter().any(|owner| self.owners.contains(owner)) {
            return true;
        }
        meta.service
            .as_deref()
            .is_some_and(|svc| self.services.as_ref().is_some_and(|set| set.is_match(svc)))
    }

    pub fn uses_owner(&self) -> bool {
        self.uses_owner
    }

    pub fn uses_service(&self) -> bool {
        self.uses_service
    }
}

/// Compiled `<from> -> <to>` exception on an edge fitness rule.
#[derive(Debug, Clone)]
pub struct EdgeException {
    pub from: CompiledSelector,
    pub to: CompiledSelector,
}

impl EdgeException {
    pub fn compile_list(list: Option<&StringOrList>) -> Result<Vec<Self>, SveloError> {
        let Some(entries) = list else {
            return Ok(Vec::new());
        };
        let mut compiled = Vec::with_capacity(entries.len());
        for raw in entries.iter() {
            let (left, right) = raw.split_once("->").ok_or_else(|| {
                SveloError::Config(format!(
                    "edge exception {raw:?} must use '<from> -> <to>' syntax"
                ))
            })?;
            compiled.push(Self {
                from: CompiledSelector::compile(&[left.trim().to_string()])?,
                to: CompiledSelector::compile(&[right.trim().to_string()])?,
            });
        }
        Ok(compiled)
    }

    pub fn matches(&self, src: &NodeMeta, dst: &NodeMeta) -> bool {
        self.from.matches(src) && self.to.matches(dst)
    }
}

/// Evaluate all `forbid_dependency` and `allow_only_dependencies` rules in `rules`
/// over the original file `graph` in O(V + E) time.
#[tracing::instrument(skip_all)]
pub fn check_fitness_dependency_rules(
    graph: &Graph,
    attrs: &NodeAttributes,
    rules: &[CustomRule],
) -> Result<Vec<Finding>, SveloError> {
    let mut findings = Vec::new();
    for rule in rules {
        let Some(kind) = rule.kind else { continue };
        if !matches!(
            kind,
            FitnessRuleKind::ForbidDependency | FitnessRuleKind::AllowOnlyDependencies
        ) {
            continue;
        }
        evaluate_dep_rule(graph, attrs, rule, kind, &mut findings)?;
    }
    sort_findings(&mut findings);
    Ok(findings)
}

fn evaluate_dep_rule(
    graph: &Graph,
    attrs: &NodeAttributes,
    rule: &CustomRule,
    kind: FitnessRuleKind,
    out: &mut Vec<Finding>,
) -> Result<(), SveloError> {
    let from_sel =
        CompiledSelector::compile(rule.from.as_ref().map_or(&[], StringOrList::as_slice))?;
    let to_sel = CompiledSelector::compile(rule.to.as_ref().map_or(&[], StringOrList::as_slice))?;
    let unless = EdgeException::compile_list(rule.unless.as_ref())?;
    let needs_owner = from_sel.uses_owner()
        || to_sel.uses_owner()
        || unless
            .iter()
            .any(|ex| ex.from.uses_owner() || ex.to.uses_owner());
    if needs_owner && !attrs.ownership_available {
        let severity = rule.on_unmeasured.unwrap_or_default().severity();
        out.push(fitness_unmeasured_finding(
            &rule.id,
            "codeowners",
            severity,
            format!(
                "Rule {:?} uses owner: selectors, but CODEOWNERS data is unavailable.",
                rule.id
            ),
            Vec::new(),
        ));
        return Ok(());
    }
    let mut from_nodes = HashSet::new();
    let mut to_nodes = HashSet::new();
    for (&id, meta) in &attrs.nodes {
        if from_sel.matches(meta) {
            from_nodes.insert(id);
        }
        if to_sel.matches(meta) {
            to_nodes.insert(id);
        }
    }
    if from_nodes.is_empty() {
        out.push(fitness_empty_scope_finding(&rule.id, "from selector"));
        return Ok(());
    }
    let violations = collect_dep_violations(graph, attrs, kind, &from_nodes, &to_nodes, &unless);
    for ((src, dst), raw_refs) in violations {
        out.push(build_dep_finding(rule, kind, src, dst, raw_refs));
    }
    Ok(())
}

fn collect_dep_violations<'a>(
    graph: &'a Graph,
    attrs: &'a NodeAttributes,
    kind: FitnessRuleKind,
    from_nodes: &HashSet<NodeId>,
    to_nodes: &HashSet<NodeId>,
    unless: &[EdgeException],
) -> BTreeMap<(&'a str, &'a str), Vec<&'a Ref>> {
    let mut violations: BTreeMap<(&'a str, &'a str), Vec<&'a Ref>> = BTreeMap::new();
    for edge in &graph.edges {
        if edge.from == edge.to || !from_nodes.contains(&edge.from) {
            continue;
        }
        let violates = match kind {
            FitnessRuleKind::ForbidDependency => to_nodes.contains(&edge.to),
            FitnessRuleKind::AllowOnlyDependencies => {
                !from_nodes.contains(&edge.to) && !to_nodes.contains(&edge.to)
            }
            _ => false,
        };
        if !violates {
            continue;
        }
        let (Some(src), Some(dst)) = (attrs.nodes.get(&edge.from), attrs.nodes.get(&edge.to))
        else {
            continue;
        };
        if unless.iter().any(|ex| ex.matches(src, dst)) {
            continue;
        }
        violations
            .entry((src.path.as_str(), dst.path.as_str()))
            .or_default()
            .extend(edge.refs.iter());
    }
    violations
}

fn build_dep_finding(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    src: &str,
    dst: &str,
    raw_refs: Vec<&Ref>,
) -> Finding {
    let detail = if rule.message.trim().is_empty() {
        match kind {
            FitnessRuleKind::ForbidDependency => {
                format!("Rule {:?}: forbidden dependency {src} -> {dst}.", rule.id)
            }
            FitnessRuleKind::AllowOnlyDependencies => {
                format!("Rule {:?}: disallowed dependency {src} -> {dst}.", rule.id)
            }
            _ => format!("Rule {:?}: {src} -> {dst}.", rule.id),
        }
    } else {
        format!("{} ({src} -> {dst})", rule.message.trim())
    };
    Finding {
        kind: FindingKind::FitnessRule,
        id: fitness_finding_id(&rule.id, kind, &[src, dst]),
        severity: rule.severity.to_severity(),
        message: Some(detail),
        evidence: dedup_refs(raw_refs),
        nodes: vec![src.to_string(), dst.to_string()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

pub(crate) fn dedup_refs(mut raw_refs: Vec<&Ref>) -> Vec<Ref> {
    raw_refs.sort_by(|left, right| {
        (&left.file, left.line, &left.raw).cmp(&(&right.file, right.line, &right.raw))
    });
    raw_refs.dedup();
    raw_refs.truncate(MAX_EVIDENCE_REFS);
    raw_refs.into_iter().cloned().collect()
}

pub(crate) fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(|| left.id.cmp(&right.id))
    });
}

fn build_optional_globset(
    builder: GlobSetBuilder,
    non_empty: bool,
) -> Result<Option<GlobSet>, SveloError> {
    if !non_empty {
        return Ok(None);
    }
    builder
        .build()
        .map(Some)
        .map_err(|e| SveloError::Config(e.to_string()))
}

fn compile_glob(pattern: &str) -> Result<Glob, SveloError> {
    Glob::new(pattern).map_err(|err| SveloError::Config(format!("invalid glob {pattern:?}: {err}")))
}
