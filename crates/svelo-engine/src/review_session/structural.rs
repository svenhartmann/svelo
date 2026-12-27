//! Structural architecture findings, fitness rules, ownership, and source binding.
use super::model::{ReviewFinding, error, file_fingerprint, hash};
use crate::comparison::{self, Comparison};
use crate::config::LoadedConfig;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::{Config, Finding, Graph, NodeId, Report, ReviewSources, SveloError};

pub(super) struct StructuralScope<'a> {
    pub(super) root: &'a Path,
    pub(super) config: &'a Config,
    pub(super) graph: &'a Graph,
    pub(super) report: &'a Report,
    pub(super) base: Option<&'a str>,
}

pub(super) fn compare_base(
    root: &Path,
    effective: &LoadedConfig,
    graph: &Graph,
    report: &Report,
    base: Option<&str>,
) -> Result<Option<Comparison>, SveloError> {
    base.map(|b| comparison::compare_to_ref(root, effective, graph, report, b))
        .transpose()
}

pub(super) fn ownership_fingerprints(
    root: &Path,
) -> Result<BTreeMap<&'static str, String>, SveloError> {
    let repository = crate::ownership::repository_root(root)?;
    let mut ownership = BTreeMap::new();
    for path in [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"] {
        ownership.insert(path, file_fingerprint(&repository, path));
    }
    Ok(ownership)
}

/// Shared review context: collected sources, ownership assignments, node names, and source hashes.
pub(super) struct ReviewContext<'a> {
    pub(super) sources: ReviewSources,
    pub(super) owners: crate::ownership::OwnershipReport,
    pub(super) names: BTreeMap<NodeId, &'a str>,
    /// Current content hash per mapped source node name.
    source_hashes: BTreeMap<String, String>,
}

impl<'a> ReviewContext<'a> {
    pub(super) fn collect(
        root: &Path,
        config: &Config,
        graph: &'a Graph,
    ) -> Result<Self, SveloError> {
        let sources = crate::review_sources::collect_review_sources(
            root,
            config,
            graph,
            &config.review.git_since,
        )?;
        let owners =
            crate::ownership::analyze_ownership(root, graph, &sources, &config.ownership_rules)?;
        let names: BTreeMap<_, _> = graph
            .nodes
            .iter()
            .map(|n| (n.id, n.name.as_str()))
            .collect();
        let mut source_hashes = BTreeMap::new();
        for source in &sources.files {
            if let (Some(path), Some(name)) = (&source.path, names.get(&source.node_id)) {
                source_hashes.insert((*name).to_owned(), file_fingerprint(root, path));
            }
        }
        Ok(Self {
            sources,
            owners,
            names,
            source_hashes,
        })
    }

    /// Current architecture findings, marked new or existing against the base;
    /// base findings no longer observed follow them.
    pub(super) fn structural_findings(
        &self,
        scope: &StructuralScope<'_>,
        compared: Option<&Comparison>,
    ) -> Result<Vec<ReviewFinding>, SveloError> {
        let new: BTreeSet<_> = compared
            .map(|c| c.new_findings.iter().map(comparison::identity).collect())
            .unwrap_or_default();
        let edges = self.canonical_edges(scope.graph);
        let mut findings = Vec::new();
        for finding in comparison::comparison_findings(scope.graph, scope.report, scope.config)? {
            let change = if scope.base.is_none() {
                "not_compared"
            } else if new.contains(&comparison::identity(&finding)) {
                "new"
            } else {
                "existing"
            };
            findings.push(self.bound_finding(scope.config, &finding, change, &edges)?);
        }
        for f in compared.iter().flat_map(|c| &c.resolved_findings) {
            findings.push(structural_finding(f, "not_observed_in_current")?);
        }
        Ok(findings)
    }

    /// Declarative fitness-rule findings as category `fitness_rule`.
    pub(super) fn fitness_findings(
        &self,
        scope: &StructuralScope<'_>,
        compared: Option<&Comparison>,
    ) -> Result<Vec<ReviewFinding>, SveloError> {
        if !scope.config.rules.has_fitness_rules() {
            return Ok(Vec::new());
        }
        let base_ids: BTreeSet<&str> = compared
            .into_iter()
            .flat_map(|c| c.base_fitness.iter().map(|f| f.id.as_str()))
            .collect();
        let evaluated = crate::fitness::evaluate_fitness_rules(
            scope.root,
            scope.config,
            scope.graph,
            scope.report,
        )?;
        let mut findings = Vec::with_capacity(evaluated.len());
        for finding in evaluated {
            let change = if scope.base.is_none() {
                "not_compared"
            } else if base_ids.contains(finding.id.as_str()) {
                "existing"
            } else {
                "new"
            };
            findings.push(self.fitness_finding(&finding, change)?);
        }
        Ok(findings)
    }

    /// A report may already be stale when accepted. Its stale flag and imported
    /// hashes do not change on a second edit; bind decisions to current mapped
    /// source contents as well, without claiming that the producer was rerun.
    pub(super) fn bind_current_sources(
        &self,
        findings: &mut [ReviewFinding],
    ) -> Result<(), SveloError> {
        let source_hashes = &self.source_hashes;
        for finding in findings.iter_mut().filter(|f| f.category != "architecture") {
            let current_sources: BTreeMap<_, _> = finding
                .nodes
                .iter()
                .map(|name| (name, source_hashes.get(name)))
                .collect();
            finding.evidence["current_source_hashes"] =
                serde_json::to_value(current_sources).map_err(error)?;
            finding.fingerprint = hash(&(&finding.source_status, &finding.evidence))?;
        }
        Ok(())
    }

    fn fitness_finding(
        &self,
        finding: &Finding,
        change: &str,
    ) -> Result<ReviewFinding, SveloError> {
        let rule_id = finding
            .id
            .strip_prefix("fitness:")
            .or_else(|| finding.id.strip_prefix("fitness-unmeasured:"))
            .or_else(|| finding.id.strip_prefix("fitness-empty-scope:"))
            .and_then(|rest| rest.split(':').next())
            .unwrap_or("");
        let mut details = serde_json::to_value(finding).map_err(error)?;
        if let Some(obj) = details.as_object_mut() {
            obj.insert("rule_id".into(), json!(rule_id));
            if let Some((pack, _)) = rule_id.split_once('/') {
                obj.insert("pack".into(), json!(pack));
            }
            obj.insert(
                "unmeasured".into(),
                json!(finding.id.starts_with("fitness-unmeasured:")),
            );
        }
        let owners = self
            .owners
            .assignments
            .iter()
            .filter(|o| finding.nodes.iter().any(|n| n == &o.name))
            .flat_map(|o| o.owners.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(ReviewFinding {
            id: finding.id.clone(),
            fingerprint: String::new(),
            category: "fitness_rule".into(),
            severity: serde_json::to_value(finding.severity)
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            title: finding
                .message
                .clone()
                .unwrap_or_else(|| finding.id.clone()),
            nodes: finding.nodes.clone(),
            change: change.into(),
            source_status: "analyzed".into(),
            evidence: details,
            suggested_owners: owners,
            disposition: "open".into(),
            decision: None,
        })
    }

    /// Graph edges by node name, so fingerprints survive renumbered node ids.
    fn canonical_edges(&self, graph: &Graph) -> Vec<Value> {
        graph
            .edges
            .iter()
            .map(|e| {
                json!({
                    "from": self.names.get(&e.from),
                    "to": self.names.get(&e.to),
                    "count": e.count,
                    "refs": e.refs,
                })
            })
            .collect()
    }

    /// An architecture finding with the edges, sources and owners of its nodes.
    fn bound_finding(
        &self,
        config: &Config,
        finding: &Finding,
        change: &str,
        edges: &[Value],
    ) -> Result<ReviewFinding, SveloError> {
        let mut item = structural_finding(finding, change)?;
        let related = |name: &str| {
            finding.nodes.iter().any(|n| {
                name == n
                    || name
                        .strip_prefix(n)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        };
        let edges: Vec<_> = edges
            .iter()
            .filter(|e| {
                related(e["from"].as_str().unwrap_or("")) || related(e["to"].as_str().unwrap_or(""))
            })
            .collect();
        let hashes: BTreeMap<_, _> = self
            .source_hashes
            .iter()
            .filter(|(name, _)| related(name))
            .collect();
        // Full stored edges and source contents bind acceptance: unchanged SCC
        // membership must not hide a denser cycle or changed source evidence.
        item.fingerprint = hash(
            &json!({"finding": item.evidence, "edges": edges, "sources": hashes, "policy": config}),
        )?;
        item.suggested_owners = self
            .owners
            .assignments
            .iter()
            .filter(|o| related(&o.name))
            .flat_map(|o| o.owners.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(item)
    }
}

fn structural_finding(f: &Finding, change: &str) -> Result<ReviewFinding, SveloError> {
    let id = crate::evaluation::finding_id(f);
    let mut details = serde_json::to_value(f).map_err(error)?;
    details.as_object_mut().unwrap().remove("id");
    Ok(ReviewFinding {
        id,
        fingerprint: hash(&details)?,
        category: "architecture".into(),
        severity: serde_json::to_value(f.severity)
            .unwrap()
            .as_str()
            .unwrap()
            .into(),
        title: f
            .message
            .clone()
            .unwrap_or_else(|| format!("{:?}: {}", f.kind, f.nodes.join(" → "))),
        nodes: f.nodes.clone(),
        change: change.into(),
        source_status: "analyzed".into(),
        evidence: details,
        suggested_owners: vec![],
        disposition: "open".into(),
        decision: None,
    })
}
