//! Explicit architecture reviews join existing observations without changing CI policy.
use crate::change_context::DiffSelection;
use crate::comparison::{self, Comparison};
use crate::config::LoadedConfig;
use crate::effective::AnalysisRun;
use crate::evidence_import as evidence;
pub use crate::review_register::ReviewDecisionImport;
use crate::review_register::{decisions_fingerprint, review_disposition as disposition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use svelo_core::CanonicalPath;
use svelo_core::{
    DecisionKind, Finding, Graph, NodeId, NodeKind, ReviewDecision, ReviewSources, ServiceTopology,
    SveloError,
};

const LATEST: &str = ".svelo/review.json";
/// Saved review reports with the decision layout of the register.
const REPORT_SCHEMA: u32 = 2;
const MAX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub id: String,
    pub fingerprint: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub nodes: Vec<String>,
    pub change: String,
    pub source_status: String,
    pub evidence: Value,
    pub suggested_owners: Vec<String>,
    pub disposition: String,
    pub decision: Option<ReviewDecision>,
}
impl ReviewFinding {
    fn valid_decision_ref(s: &str) -> bool {
        if evidence::valid_hash(s) {
            return true;
        }
        let fitness_prefix = s.starts_with("fitness:")
            || s.starts_with("fitness-unmeasured:")
            || s.starts_with("fitness-empty-scope:");
        fitness_prefix
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":/_-.".contains(&b))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewReport {
    #[serde(skip)]
    recording_guard: Option<ReviewGuard>,
    pub schema_version: u32,
    /// Analysis identity, independent of review decisions.
    pub revision: String,
    pub input_fingerprint: String,
    pub decision_fingerprint: String,
    pub generated_at_unix: u64,
    pub project_root: String,
    /// Explicit policy selection, retained for reproducible viewer commands.
    #[serde(default)]
    pub config_path: Option<String>,
    pub base_ref: Option<String>,
    pub status: String,
    pub summary: Value,
    pub comparison: Option<Value>,
    pub changes: Option<Value>,
    pub impact: Value,
    pub findings: Vec<ReviewFinding>,
    pub evidence: Vec<Value>,
    pub gaps: Vec<Value>,
    /// Register entries bound to review findings (`finding_fingerprint`).
    pub decisions: Vec<ReviewDecision>,
    pub unmatched_decisions: Vec<ReviewDecision>,
    pub architecture: Value,
    pub limitations: Vec<String>,
}
#[derive(Debug, Clone)]
struct ReviewGuard {
    config_path: Option<PathBuf>,
    declared_inputs: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedReview {
    pub status: String,
    pub report: Option<ReviewReport>,
    pub diagnostics: Vec<String>,
}
fn error(message: impl std::fmt::Display) -> SveloError {
    SveloError::Analysis(format!("architecture review: {message}"))
}
fn hash(value: &impl Serialize) -> Result<String, SveloError> {
    Ok(evidence::hash(&serde_json::to_vec(value).map_err(error)?))
}
/// Expiry can change the live review even when no file was edited.
pub fn review_session_fingerprint(root: &Path, now: u64) -> String {
    format!(
        "{}:{}:{}",
        evidence::file_fingerprint(root, LATEST, MAX_BYTES),
        decisions_fingerprint(root),
        now / 86_400
    )
}
fn inputs(
    root: &Path,
    loaded: &LoadedConfig,
    base: Option<&str>,
    precomputed_services: Option<&ServiceTopology>,
) -> Result<String, SveloError> {
    let owned_services;
    let services = match precomputed_services {
        Some(existing) => existing,
        None => {
            owned_services = svelo_services::analyze_services(root)?;
            &owned_services
        }
    };
    let source = crate::change_context::input_revision(root, loaded)?;
    let repository = crate::ownership::repository_root(root)?;
    let mut ownership = BTreeMap::new();
    for path in [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"] {
        ownership.insert(
            path,
            evidence::file_fingerprint(&repository, path, MAX_BYTES),
        );
    }
    hash(&json!({
        "definition":"architecture-review/v3", "version":env!("CARGO_PKG_VERSION"),
        "source":source, "ownership":ownership, "services":services,
        "security":crate::security::security_fingerprint(root,&loaded.config)?,
        "security_snapshot":evidence::file_fingerprint(root, ".svelo/security.json", MAX_BYTES),
        "coverage":crate::test_coverage::test_coverage_fingerprint(root),
        "quality":crate::quality_findings::quality_findings_fingerprint(root),
        "tests":crate::test_evidence::test_evidence_fingerprint(root),
        "mutations":crate::mutation_report::mutation_fingerprint(root),
        "duplicates":crate::duplicates::duplication_fingerprint(root),
        "pattern_contracts":crate::patterns::pattern_inputs_fingerprint(root,&loaded.config),
        "contracts":crate::api_contracts::api_contracts_fingerprint(root),
        "base_commit":base.map(|b|crate::change_context::changed_files(root,b).map(|d|d.commit)).transpose()?
    }))
}

/// Generate one report. Tests, scanners and project builds are not launched.
/// Decisions and review records are written only through the explicit functions.
pub fn generate_review(
    root: &Path,
    config_path: Option<&Path>,
    base: Option<&str>,
    now: u64,
) -> Result<(ReviewReport, AnalysisRun), SveloError> {
    if base.is_some_and(|b| b.is_empty() || b.len() > 4096 || b.contains('\0')) {
        return Err(error(
            "base must be a nonempty Git reference of at most 4096 bytes",
        ));
    }
    let root = root.canonical()?;
    let declared = crate::config::load_config(config_path, &root)?;
    let services = svelo_services::analyze_services(&root)?;
    let request = ReviewRequest {
        before: inputs(&root, &declared, base, Some(&services))?,
        decision_fingerprint: decisions_fingerprint(&root),
        root,
        config_path,
        base,
        now,
    };
    let decisions = load_decisions(&request.root)?;
    let run = crate::effective::analyze_run_quiet(
        &request.root,
        &declared,
        crate::pipeline::Level::Module,
    )?;
    let mut report = ReviewBuilder::assemble(&request, &run, decisions, services)?;
    evaluate_decisions(&mut report, now);
    request.ensure_unchanged()?;
    Ok((report, run))
}
const LIMITATIONS: [&str; 6] = [
    "Review decisions do not change check/quality/security gates or cycle baselines.",
    "The selected Git commit is compared directly with the working tree, including uncommitted sources. No merge base is inferred. Both revisions use current policy.",
    "Not observed in current analysis is not proof of repair when coverage differs. Deleted files' former callers are not reconstructed.",
    "Imported findings are not compared against the Git base. Contract changes use the previous explicit import. Producer revision remains unverified.",
    "Static impact and producer-supplied test mappings cannot establish that other tests are safe to skip. No tests or project builds were executed.",
    "Project text and decision links are untrusted data; links are not fetched. Saved reports preserve their original analysis and decision state.",
];
/// Statuses of evidence that is present; every other status is a gap.
const AVAILABLE: [&str; 4] = ["ready", "complete", "available", "not_applicable"];
/// Statuses without an import, where an unverified producer adds no second gap.
const NOT_IMPORTED: [&str; 3] = ["not_imported", "not_scanned", "error"];
const UNVERIFIED: &str = "unverified";
/// What one review was asked for, and what must still hold when it is reported.
struct ReviewRequest<'a> {
    root: PathBuf,
    config_path: Option<&'a Path>,
    base: Option<&'a str>,
    now: u64,
    /// Declared inputs before analysis.
    before: String,
    decision_fingerprint: String,
}
impl ReviewRequest<'_> {
    fn ensure_unchanged(&self) -> Result<(), SveloError> {
        let declared = crate::config::load_config(self.config_path, &self.root)?;
        if self.before != inputs(&self.root, &declared, self.base, None)?
            || self.decision_fingerprint != decisions_fingerprint(&self.root)
        {
            return Err(error(
                "inputs changed during review; retry before recording decisions",
            ));
        }
        Ok(())
    }
}
/// Imported and scanned evidence the review reads; no producer is run.
struct Evidence {
    coverage: crate::test_coverage::TestCoverageReport,
    quality: crate::quality_findings::QualityReport,
    tests: crate::test_evidence::TestEvidenceReport,
    security: crate::security::SecurityReport,
    mutations: crate::mutation_report::MutationReport,
    duplicates: crate::duplicates::DuplicationReport,
    services: ServiceTopology,
    contracts: crate::api_contracts::ApiContractReport,
    search_quality: svelo_core::SearchQualityConfig,
}
impl Evidence {
    fn read(root: &Path, run: &AnalysisRun, services: ServiceTopology) -> Result<Self, SveloError> {
        let (config, graph) = (&run.config, &run.graph);
        let coverage = crate::test_coverage::read_test_coverage(root, config, graph);
        let quality = crate::quality_findings::read_quality_findings(root, config, graph);
        let tests = crate::test_evidence::read_test_evidence(root, config, graph);
        let security = crate::security::read_security(root, config);
        let mutations = crate::mutation_report::read_mutations(root, config, graph);
        let duplicates = crate::duplicates::read_duplicates(root, config, graph);
        let contracts = crate::api_contracts::read_api_contracts(root, &services);
        Ok(Self {
            coverage,
            quality,
            tests,
            security,
            mutations,
            duplicates,
            services,
            contracts,
            search_quality: config.search_quality.clone(),
        })
    }
    /// Reported findings of every source, in a fixed source order.
    fn findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let mut findings = self.duplication_findings()?;
        findings.extend(self.quality_findings()?);
        findings.extend(self.security_findings()?);
        findings.extend(self.contract_findings()?);
        findings.extend(self.test_findings()?);
        findings.extend(self.mutation_findings()?);
        findings.extend(self.search_findings());
        Ok(findings)
    }
    fn search_findings(&self) -> Vec<ReviewFinding> {
        if self.services.elasticsearch.artifacts.is_empty() {
            return Vec::new();
        }
        let cfg = &self.search_quality;
        svelo_search::search_quality(&self.services, cfg)
            .findings
            .iter()
            .map(|f| {
                let id = crate::search_quality::finding_id(f);
                let sev = crate::search_quality::severity_str(crate::search_quality::severity_of(
                    &f.rule, cfg,
                ));
                ReviewFinding {
                    id: id.clone(),
                    fingerprint: id,
                    category: "architecture".into(),
                    severity: sev.into(),
                    title: crate::search_quality::format_message(f),
                    nodes: Vec::new(),
                    change: "not_compared".into(),
                    source_status: "ready".into(),
                    evidence: json!({
                        "finding_kind": "search_quality",
                        "rule": f.rule,
                        "scope": f.scope,
                        "subject": f.subject,
                        "services": f.services,
                        "diff": f.diff,
                        "evidence": f.evidence,
                    }),
                    suggested_owners: Vec::new(),
                    disposition: "open".into(),
                    decision: None,
                }
            })
            .collect()
    }
    fn duplication_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let duplicates = &self.duplicates;
        duplicates.groups.iter().map(|group| imported_finding("duplication",&group.id,"warning",
            &format!("Reported duplicate block: {} tokens at {} source locations",group.tokens,group.occurrences.len()),
            group.occurrences.iter().filter_map(|o|o.node.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
            &group.status,json!({"group":group,"producer_version":duplicates.producer_version,"producer_revision":UNVERIFIED}))).collect()
    }
    fn quality_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        self.quality
            .findings
            .iter()
            .filter(|f| {
                !(f.suppressed
                    || f.baseline_state.as_deref() == Some("absent")
                    || f.level == "none")
            })
            .map(|f| {
                imported_finding(
                    "quality",
                    &f.id,
                    &f.level,
                    &f.message,
                    f.node.iter().cloned().collect(),
                    &f.status,
                    serde_json::to_value(f).map_err(error)?,
                )
            })
            .collect()
    }
    fn security_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let identity = |f: &crate::security::SecurityFinding| {
            hash(&(
                f.id.as_str(),
                f.package.as_str(),
                f.installed_version.as_str(),
                f.ecosystem.as_str(),
                &f.targets,
            ))
        };
        self.security
            .findings
            .iter()
            .map(|f| {
                imported_finding(
                    "security",
                    &identity(f)?,
                    &f.severity,
                    &f.title,
                    vec![],
                    &self.security.status,
                    serde_json::to_value(f).map_err(error)?,
                )
            })
            .collect()
    }
    fn contract_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        self.contracts.contracts.iter()
            .flat_map(|contract| contract.changes.iter().map(move |change| (contract, change)))
            .map(|(contract, change)| imported_finding("contract",&hash(&(&contract.provider,&change.operation,&change.kind))?,&change.severity,&change.message,vec![],&contract.source_status,json!({"provider":contract.provider,"change":change,"comparison_status":contract.comparison_status,"compared_with":"previous_explicit_import"})))
            .collect()
    }
    fn test_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let tests = &self.tests;
        tests
            .tests
            .iter()
            .filter(|test| matches!(test.outcome.as_str(), "failed" | "error"))
            .map(|test| {
                imported_finding(
                    "tests",
                    &test.id,
                    "error",
                    &format!(
                        "Reported test {}: {} / {}",
                        test.outcome, test.suite, test.name
                    ),
                    test.mappings
                        .iter()
                        .filter_map(|m| m.node.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    &tests.status,
                    json!({"test":test,"producer_revision":UNVERIFIED,"report_path":tests.report_path}),
                )
            })
            .collect()
    }
    fn mutation_findings(&self) -> Result<Vec<ReviewFinding>, SveloError> {
        let mutations = &self.mutations;
        mutations
            .files
            .iter()
            .flat_map(|file| file.mutants.iter().map(move |mutation| (file, mutation)))
            .filter(|(_, mutation)| matches!(mutation.status.as_str(), "Survived" | "NoCoverage"))
            .map(|(file, mutation)| imported_finding(
                "mutations", &hash(&(&file.path,&mutation.id))?, "warning",
                &format!("Reported undetected mutation ({}) at {}:{}",mutation.status,file.path,mutation.location.start.line),
                file.node.iter().cloned().collect(), &file.status,
                json!({"path":file.path,"source_sha256":file.source_sha256,"mutation":mutation,"producer":mutations.producer,"producer_version":mutations.producer_version,"producer_revision":UNVERIFIED,"interpretation":"Review the reported mutation and test assertions. An undetected mutation is not proof of a production bug; it may be equivalent."}),
            ))
            .collect()
    }
}
/// One review being assembled: shared analysis state and the rows each phase adds.
struct ReviewBuilder<'a> {
    request: &'a ReviewRequest<'a>,
    run: &'a AnalysisRun,
    sources: ReviewSources,
    owners: crate::ownership::OwnershipReport,
    names: BTreeMap<NodeId, &'a str>,
    /// Current content hash per mapped source node name.
    source_hashes: BTreeMap<String, String>,
    findings: Vec<ReviewFinding>,
    evidence: Vec<Value>,
    gaps: Vec<Value>,
}
impl<'a> ReviewBuilder<'a> {
    /// The review phases in order; decisions are evaluated by the caller.
    fn assemble(
        request: &'a ReviewRequest<'a>,
        run: &'a AnalysisRun,
        decisions: Vec<ReviewDecision>,
        services: ServiceTopology,
    ) -> Result<ReviewReport, SveloError> {
        let (root, base) = (request.root.as_path(), request.base);
        let effective = run.effective_config();
        let compared = base
            .map(|b| {
                crate::comparison::compare_to_ref(root, &effective, &run.graph, &run.report, b)
            })
            .transpose()?;
        let mut review = Self::new(request, run)?;
        review.structural_findings(compared.as_ref())?;
        review.fitness_findings(compared.as_ref())?;
        let evidence = Evidence::read(root, run, services)?;
        review.record_evidence(&evidence);
        review.findings.extend(evidence.findings()?);
        review.bind_current_sources()?;
        let diff = base
            .map(|b| crate::change_context::changed_files(root, b))
            .transpose()?;
        let (changes, impact, architecture) = review.impact(diff.as_ref(), &evidence)?;
        review.findings.sort_by(|a, b| {
            priority(&a.severity)
                .cmp(&priority(&b.severity))
                .then_with(|| a.id.cmp(&b.id))
        });
        let input_fingerprint = inputs(root, &effective, base, Some(&evidence.services))?;
        // Unanalyzed files (including an exported decision document) are context,
        // not analysis inputs. Adding a decision file cannot invalidate itself.
        let revision = hash(
            &json!({"inputs":input_fingerprint,"findings":review.findings,"owners":review.owners,"architecture":architecture}),
        )?;
        let selected_config = request.config_path.map(|p| p.canonical()).transpose()?;
        Ok(ReviewReport {
            recording_guard: Some(ReviewGuard {
                config_path: selected_config.clone(),
                declared_inputs: request.before.clone(),
            }),
            schema_version: REPORT_SCHEMA,
            revision,
            input_fingerprint,
            decision_fingerprint: request.decision_fingerprint.clone(),
            generated_at_unix: request.now,
            project_root: root.to_string_lossy().into_owned(),
            base_ref: base.map(str::to_owned),
            config_path: selected_config.map(|p| p.to_string_lossy().into_owned()),
            status: String::new(),
            summary: Value::Null,
            comparison: compared
                .map(serde_json::to_value)
                .transpose()
                .map_err(error)?,
            changes,
            impact,
            findings: review.findings,
            evidence: review.evidence,
            gaps: review.gaps,
            decisions,
            unmatched_decisions: vec![],
            architecture,
            limitations: LIMITATIONS.map(String::from).to_vec(),
        })
    }
    fn new(request: &'a ReviewRequest<'a>, run: &'a AnalysisRun) -> Result<Self, SveloError> {
        let root = request.root.as_path();
        let sources = crate::review_sources::collect_review_sources(
            root,
            &run.config,
            &run.graph,
            &run.config.review.git_since,
        )?;
        let owners = crate::ownership::analyze_ownership(
            root,
            &run.graph,
            &sources,
            &run.config.ownership_rules,
        )?;
        let names: BTreeMap<_, _> = run
            .graph
            .nodes
            .iter()
            .map(|n| (n.id, n.name.as_str()))
            .collect();
        let mut source_hashes = BTreeMap::new();
        for source in &sources.files {
            if let (Some(path), Some(name)) = (&source.path, names.get(&source.node_id)) {
                source_hashes.insert(
                    (*name).to_owned(),
                    evidence::file_fingerprint(root, path, MAX_BYTES),
                );
            }
        }
        Ok(Self {
            request,
            run,
            sources,
            owners,
            names,
            source_hashes,
            findings: Vec::new(),
            evidence: Vec::new(),
            gaps: Vec::new(),
        })
    }
    /// Current architecture findings, marked new or existing against the base;
    /// base findings no longer observed follow them.
    fn structural_findings(&mut self, compared: Option<&Comparison>) -> Result<(), SveloError> {
        let new: BTreeSet<_> = compared
            .map(|c| c.new_findings.iter().map(comparison::identity).collect())
            .unwrap_or_default();
        let edges = self.canonical_edges();
        let run = self.run;
        for finding in comparison::comparison_findings(&run.graph, &run.report, &run.config)? {
            let change = if self.request.base.is_none() {
                "not_compared"
            } else if new.contains(&comparison::identity(&finding)) {
                "new"
            } else {
                "existing"
            };
            let item = self.bound_finding(&finding, change, &edges)?;
            self.findings.push(item);
        }
        for f in compared.iter().flat_map(|c| &c.resolved_findings) {
            self.findings
                .push(structural_finding(f, "not_observed_in_current")?);
        }
        Ok(())
    }
    /// Declarative fitness-rule findings as category `fitness_rule`.
    fn fitness_findings(&mut self, compared: Option<&Comparison>) -> Result<(), SveloError> {
        if !self.run.config.rules.has_fitness_rules() {
            return Ok(());
        }
        let base_ids: BTreeSet<&str> = compared
            .into_iter()
            .flat_map(|c| c.base_fitness.iter().map(|f| f.id.as_str()))
            .collect();
        let evaluated = crate::fitness::evaluate_fitness_rules(
            &self.request.root,
            &self.run.config,
            &self.run.graph,
            &self.run.report,
        )?;
        for finding in evaluated {
            let change = if self.request.base.is_none() {
                "not_compared"
            } else if base_ids.contains(finding.id.as_str()) {
                "existing"
            } else {
                "new"
            };
            self.findings.push(self.fitness_finding(&finding, change)?);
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
    fn canonical_edges(&self) -> Vec<Value> {
        self.run
            .graph
            .edges
            .iter()
            .map(|e| {
                json!({
                    "from":self.names.get(&e.from),"to":self.names.get(&e.to),"count":e.count,"refs":e.refs
                })
            })
            .collect()
    }
    /// An architecture finding with the edges, sources and owners of its nodes.
    fn bound_finding(
        &self,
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
            &json!({"finding":item.evidence,"edges":edges,"sources":hashes,"policy":self.run.config}),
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
    /// One evidence row; missing, incomplete or unverified evidence is also a gap.
    fn record(
        &mut self,
        source: &str,
        status: &str,
        unverified: bool,
        count: usize,
        diagnostics: &[String],
    ) {
        self.evidence.push(json!({"source":source,"status":status,"records":count,"producer_revision":if unverified {UNVERIFIED} else {"analyzed_inputs"},"diagnostics":diagnostics}));
        if !AVAILABLE.contains(&status) {
            self.gaps.push(json!({"source":source,"status":status,"reason":"Evidence is missing, incomplete, stale or unavailable; absence of findings is not a clean result."}));
        }
        if unverified && !NOT_IMPORTED.contains(&status) {
            self.gaps.push(json!({"source":source,"status":UNVERIFIED,"reason":"Producer revision, tool configuration and tests are not verified by this import."}));
        }
    }
    fn record_evidence(&mut self, e: &Evidence) {
        let graph = &self.run.graph;
        let semantic = graph.semantic.as_ref();
        self.record(
            "semantic",
            semantic.map_or("unavailable", |s| s.status.as_str()),
            false,
            graph.nodes.len(),
            &semantic.map(|s| s.diagnostics.clone()).unwrap_or_default(),
        );
        let (c, q, t, s) = (&e.coverage, &e.quality, &e.tests, &e.security);
        self.record("coverage", &c.status, true, c.files.len(), &c.diagnostics);
        self.record("quality", &q.status, true, q.findings.len(), &q.diagnostics);
        self.record("tests", &t.status, true, t.tests.len(), &t.diagnostics);
        self.record(
            "security",
            &s.status,
            false,
            s.findings.len(),
            &s.diagnostics,
        );
        let (m, a, d) = (&e.mutations, &e.contracts, &e.duplicates);
        self.record("mutations", &m.status, true, m.files.len(), &m.diagnostics);
        self.record(
            "contracts",
            &a.status,
            true,
            a.contracts.len(),
            &a.diagnostics,
        );
        self.record(
            "duplicates",
            &d.status,
            true,
            d.groups.len(),
            &d.diagnostics,
        );
    }
    /// A report may already be stale when accepted. Its stale flag and imported
    /// hashes do not change on a second edit; bind decisions to current mapped
    /// source contents as well, without claiming that the producer was rerun.
    fn bind_current_sources(&mut self) -> Result<(), SveloError> {
        let source_hashes = &self.source_hashes;
        for finding in self
            .findings
            .iter_mut()
            .filter(|f| f.category != "architecture")
        {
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
    /// Changed sources with one current identity; without a base, the finding nodes.
    /// Returns the targets and the changed files that could not be mapped.
    fn targets(&self, diff: Option<&DiffSelection>) -> (BTreeSet<String>, Vec<Value>) {
        let mut targets = BTreeSet::new();
        let mut unresolved = Vec::new();
        let Some(diff) = diff else {
            for f in &self.findings {
                targets.extend(f.nodes.clone());
            }
            return (targets, unresolved);
        };
        for (path, status) in &diff.files {
            let matches: Vec<_> = self
                .sources
                .files
                .iter()
                .filter(|f| f.path.as_deref() == Some(path))
                .filter_map(|f| self.names.get(&f.node_id).copied())
                .collect();
            if status != "D" && matches.len() == 1 {
                targets.insert(matches[0].to_owned());
            } else {
                unresolved.push(json!({"path":path,"status":status,"reason":if status=="D" {"deleted_source_former_callers_not_reconstructed"} else {"not_uniquely_mapped_source"}}));
            }
        }
        (targets, unresolved)
    }
    /// Change impact on files, tests and modeled components. Returns the
    /// `changes`, `impact` and `architecture` report sections.
    fn impact(
        &mut self,
        diff: Option<&DiffSelection>,
        evidence: &Evidence,
    ) -> Result<(Option<Value>, Value, Value), SveloError> {
        let (targets, unresolved) = self.targets(diff);
        let affected = affected_files(&self.run.graph, &targets);
        let target_list: Vec<_> = targets.iter().take(256).cloned().collect();
        let test_impact =
            crate::test_evidence::test_impact(&self.run.graph, &evidence.tests, &target_list);
        if targets.len() > 256 {
            self.gaps.push(json!({"source":"impact","status":"partial","reason":"Test recommendations are limited to the first 256 targets.","targets_total":targets.len()}));
        }
        if !unresolved.is_empty() {
            self.gaps.push(json!({"source":"changes","status":"partial","reason":"Some changed files have no current source identity. Former callers of deletions are not reconstructed.","files":unresolved}));
        }
        let (architecture, affected_components) =
            self.architecture(&affected, &evidence.services)?;
        let changes =
            diff.map(|d| json!({"base_commit":d.commit,"files":d.files,"unresolved":unresolved}));
        let impact = json!({"selection":if self.request.base.is_some() {"changed_sources"} else {"finding_sources"},"targets":targets,"affected_files":affected,"affected_components":affected_components,"tests":test_impact,"safe_to_skip_other_tests":false});
        Ok((changes, impact, architecture))
    }
    /// Architecture context with pattern assessment, and the modeled
    /// components that contain an affected file.
    fn architecture(
        &self,
        affected: &BTreeSet<String>,
        services: &ServiceTopology,
    ) -> Result<(Value, Vec<String>), SveloError> {
        let (root, run) = (self.request.root.as_path(), self.run);
        let context =
            crate::architecture::architecture_context(root, &run.config, &run.graph, &run.report);
        let affected_components: Vec<_> = context
            .observed
            .target_model
            .as_ref()
            .map(|m| {
                m.components
                    .iter()
                    .filter(|c| c.nodes.iter().any(|n| affected.contains(n)))
                    .map(|c| c.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut architecture = serde_json::to_value(context).map_err(error)?;
        architecture["patterns"] =
            serde_json::to_value(crate::patterns::analyze_architecture_patterns(
                root,
                &run.config,
                &run.graph,
                &svelo_semantic::analyze_calls(root, &run.config),
                services,
            ))
            .map_err(error)?;
        Ok((architecture, affected_components))
    }
}
fn priority(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "critical" | "high" | "error" => 0,
        "medium" | "warning" => 1,
        _ => 2,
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
fn imported_finding(
    category: &str,
    id: &str,
    severity: &str,
    title: &str,
    nodes: Vec<String>,
    status: &str,
    details: Value,
) -> Result<ReviewFinding, SveloError> {
    Ok(ReviewFinding {
        id: hash(&(category, id))?,
        fingerprint: hash(&(status, &details))?,
        category: category.into(),
        severity: severity.to_lowercase(),
        title: title.into(),
        nodes,
        change: "not_compared".into(),
        source_status: status.into(),
        evidence: details,
        suggested_owners: vec![],
        disposition: "open".into(),
        decision: None,
    })
}
fn affected_files(graph: &Graph, targets: &BTreeSet<String>) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for node in &graph.nodes {
        if targets.iter().any(|t| {
            node.name == *t
                || node
                    .name
                    .strip_prefix(t)
                    .is_some_and(|s| s.starts_with('/'))
        }) {
            selected.insert(node.id);
        }
    }
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    for edge in &graph.edges {
        reverse.entry(edge.to).or_default().push(edge.from);
    }
    let mut stack: Vec<_> = selected.iter().copied().collect();
    while let Some(id) = stack.pop() {
        for from in reverse.get(&id).into_iter().flatten() {
            if selected.insert(*from) {
                stack.push(*from);
            }
        }
    }
    graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::File && !n.name.ends_with("/*") && selected.contains(&n.id))
        .map(|n| n.name.clone())
        .collect()
}
/// Register entries bound to review findings; other entries (recorded with
/// `review-decision` or MCP for report findings) are not review decisions.
fn load_decisions(root: &Path) -> Result<Vec<ReviewDecision>, SveloError> {
    let bound: Vec<_> = crate::review_register::load_register(root)?
        .decisions
        .into_iter()
        .filter(|d| d.finding_fingerprint.is_some())
        .collect();
    validate_decisions(&bound)?;
    Ok(bound)
}
fn validate_decisions(decisions: &[ReviewDecision]) -> Result<(), SveloError> {
    if decisions.len() > 10_000 {
        return Err(error("too many review decisions"));
    }
    let mut ids = BTreeSet::new();
    for d in decisions {
        if !ReviewFinding::valid_decision_ref(&d.finding_ref)
            || d.id != d.finding_ref
            || !d
                .finding_fingerprint
                .as_deref()
                .is_some_and(evidence::valid_hash)
            || !ids.insert(&d.finding_ref)
        {
            return Err(error(
                "decision identities must be unique SHA-256 finding values with a fingerprint",
            ));
        }
        if d.author.trim().is_empty()
            || d.author.len() > 256
            || d.note.trim().is_empty()
            || d.note.len() > 8192
        {
            return Err(error("every decision needs an author and a note"));
        }
        if d.links.len() > 20
            || d.links
                .iter()
                .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
        {
            return Err(error("decision links exceed the supported size"));
        }
        if d.decision == DecisionKind::AcceptRisk && d.expires_on.is_none() {
            return Err(error(
                "accept-risk requires expires_on (YYYY-MM-DD, inclusive UTC date)",
            ));
        }
        if let Some(date) = &d.expires_on {
            expiry_day(date)?;
        }
    }
    Ok(())
}
fn evaluate_decisions(report: &mut ReviewReport, now: u64) {
    let by_id: BTreeMap<_, _> = report
        .decisions
        .iter()
        .map(|d| (d.finding_ref.as_str(), d))
        .collect();
    let mut observed = BTreeSet::new();
    for f in &mut report.findings {
        observed.insert(f.id.clone());
        f.decision = by_id.get(f.id.as_str()).map(|d| (*d).clone());
        f.disposition = if f.change == "not_observed_in_current" {
            "not_observed"
        } else if let Some(d) = &f.decision {
            if d.finding_fingerprint.as_deref() != Some(f.fingerprint.as_str()) {
                "changed"
            } else if d
                .expires_on
                .as_ref()
                .is_some_and(|date| expiry_day(date).is_ok_and(|day| now / 86_400 > day))
            {
                "expired"
            } else {
                disposition(d.decision)
            }
        } else {
            "open"
        }
        .into();
    }
    report.unmatched_decisions = report
        .decisions
        .iter()
        .filter(|d| !observed.contains(&d.finding_ref))
        .cloned()
        .collect();
    let open = report
        .findings
        .iter()
        .filter(|f| !matches!(f.disposition.as_str(), "accepted_risk" | "not_observed"))
        .count();
    let accepted = report
        .findings
        .iter()
        .filter(|f| f.disposition == "accepted_risk")
        .count();
    report.status = if open > 0 {
        "needs_review"
    } else {
        "no_open_findings"
    }
    .into();
    report.summary = json!({"findings":report.findings.len(),"open":open,"accepted_risk":accepted,"expired":report.findings.iter().filter(|f|f.disposition=="expired").count(),"changed_decisions":report.findings.iter().filter(|f|f.disposition=="changed").count(),"not_observed":report.findings.iter().filter(|f|f.disposition=="not_observed").count(),"evidence_gaps":report.gaps.len(),"unmatched_decisions":report.unmatched_decisions.len(),"evidence_status":if report.gaps.is_empty() {"available"}else{"incomplete"}});
}
/// A strict Gregorian date, interpreted as an inclusive UTC day.
fn expiry_day(date: &str) -> Result<u64, SveloError> {
    if date.len() != 10
        || date.as_bytes()[4] != b'-'
        || date.as_bytes()[7] != b'-'
        || !date
            .bytes()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return Err(error("expiry must be YYYY-MM-DD"));
    }
    let year: u64 = date[..4].parse().map_err(error)?;
    let month: usize = date[5..7].parse().map_err(error)?;
    let day: u64 = date[8..].parse().map_err(error)?;
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > months[month - 1]
    {
        return Err(error("expiry is not a valid date from 1970 to 9999"));
    }
    let prior = year - 1;
    let days = 365 * (year - 1970) + (prior / 4 - prior / 100 + prior / 400)
        - (1969 / 4 - 1969 / 100 + 1969 / 400);
    Ok(days + months[..month - 1].iter().sum::<u64>() + day - 1)
}

/// Replace explicit decisions only after validating the complete document.
pub fn import_review_decisions(
    root: &Path,
    report: &mut ReviewReport,
    path: &Path,
    now: u64,
) -> Result<(), SveloError> {
    let bytes = evidence::read_input(root, path)?;
    apply_review_decisions(root, report, &bytes, now)
}
/// Import already-read decision bytes with the same validation as the CLI.
pub fn apply_review_decisions(
    root: &Path,
    report: &mut ReviewReport,
    bytes: &[u8],
    now: u64,
) -> Result<(), SveloError> {
    assert_current(root, report)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(error("decision document exceeds 32 MiB"));
    }
    let mut document: ReviewDecisionImport = serde_json::from_slice(bytes).map_err(error)?;
    validate_decisions(&document.decisions)?;
    crate::review_register::check_adr_gate(root, &document.decisions)?;
    document.check(&report.revision, &report.decision_fingerprint)?;
    stamp_and_check_new_decisions(report, &mut document.decisions, now)?;
    crate::review_register::replace_review_decisions(
        root,
        &document.decisions,
        &report.decision_fingerprint,
    )?;
    report.decision_fingerprint = decisions_fingerprint(root);
    report.decisions = document.decisions;
    evaluate_decisions(report, now);
    Ok(())
}
/// New or edited decisions need current observed evidence and an unexpired
/// date; they get the import time when the export carries no timestamp.
fn stamp_and_check_new_decisions(
    report: &ReviewReport,
    decisions: &mut [ReviewDecision],
    now: u64,
) -> Result<(), SveloError> {
    let findings: BTreeMap<_, _> = report.findings.iter().map(|f| (f.id.as_str(), f)).collect();
    for d in decisions
        .iter_mut()
        .filter(|d| !report.decisions.contains(d))
    {
        let Some(f) = findings.get(d.finding_ref.as_str()) else {
            return Err(error("decision refers to an unknown finding"));
        };
        let expired = d
            .expires_on
            .as_ref()
            .is_some_and(|s| expiry_day(s).is_ok_and(|day| now / 86_400 > day));
        if d.finding_fingerprint.as_deref() != Some(f.fingerprint.as_str())
            || f.disposition == "not_observed"
            || expired
        {
            return Err(error(
                "new decisions require current observed evidence and an unexpired date",
            ));
        }
        if d.ts.is_empty() {
            d.ts = crate::review_register::iso_from_unix(now);
        }
    }
    Ok(())
}
pub fn save_review(root: &Path, report: &ReviewReport) -> Result<(), SveloError> {
    assert_current(root, report)?;
    let bytes = serde_json::to_vec_pretty(report).map_err(error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(error("review exceeds 32 MiB; narrow the project scope"));
    }
    let name = format!("reviews/{}.json", evidence::hash(&bytes));
    match svelo_flow_common::project_files::write_project_file(
        root,
        Path::new(&name),
        &bytes,
        false,
    ) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = svelo_flow_common::project_files::read_repo_file(
                root,
                &Path::new(".svelo").join(&name),
                MAX_BYTES,
            )?;
            if existing != bytes {
                return Err(error(
                    "immutable review record already exists with different content",
                ));
            }
        }
        Err(e) => return Err(e.into()),
    }
    svelo_flow_common::project_files::write_project_file(
        root,
        Path::new("review.json"),
        &bytes,
        true,
    )?;
    Ok(())
}
fn assert_current(root: &Path, report: &ReviewReport) -> Result<(), SveloError> {
    let guard = report.recording_guard.as_ref().ok_or_else(|| {
        error("generate a current review before recording it or importing decisions")
    })?;
    let root = root.canonical()?;
    let loaded = crate::config::load_config(guard.config_path.as_deref(), &root)?;
    if root.to_string_lossy() != report.project_root
        || inputs(&root, &loaded, report.base_ref.as_deref(), None)? != guard.declared_inputs
    {
        return Err(error(
            "source, policy, base reference or evidence changed after review generation",
        ));
    }
    if decisions_fingerprint(&root) != report.decision_fingerprint {
        return Err(error(
            "decisions changed since review generation; reload before recording",
        ));
    }
    Ok(())
}
/// A saved report of the current layout with a valid identity.
fn parse_saved_review(bytes: &[u8]) -> Result<ReviewReport, SveloError> {
    let value: Value = serde_json::from_slice(bytes).map_err(error)?;
    if value["schema_version"] == 1 {
        return Err(error(
            "saved review predates the shared decision register; generate a new review",
        ));
    }
    let report: ReviewReport = serde_json::from_value(value).map_err(error)?;
    if report.schema_version != REPORT_SCHEMA
        || !evidence::valid_hash(&report.revision)
        || !evidence::valid_hash(&report.input_fingerprint)
    {
        return Err(error("invalid saved review identity or version"));
    }
    Ok(report)
}
/// The supplied configuration must be the effective current analysis config.
pub fn read_saved_review(root: &Path, loaded: &LoadedConfig, now: u64) -> SavedReview {
    let read = || -> Result<SavedReview, SveloError> {
        let bytes = match svelo_flow_common::project_files::read_repo_file(
            root,
            Path::new(LATEST),
            MAX_BYTES,
        ) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SavedReview {
                    status: "not_recorded".into(),
                    report: None,
                    diagnostics: vec![],
                });
            }
            Err(e) => return Err(e.into()),
        };
        let report = parse_saved_review(&bytes)?;
        let root = root.canonical()?;
        let mut diagnostics = vec![];
        if root.to_string_lossy() != report.project_root {
            diagnostics.push("Review was recorded for another project root.".into());
        }
        match inputs(&root, loaded, report.base_ref.as_deref(), None) {
            Ok(current) if current == report.input_fingerprint => {}
            Ok(_) => diagnostics.push(
                "Source, policy, base reference or evidence changed since this review.".into(),
            ),
            Err(e) => diagnostics.push(format!("Current inputs could not be verified: {e}")),
        }
        if decisions_fingerprint(&root) != report.decision_fingerprint {
            diagnostics.push("Decisions changed since this review.".into());
        }
        if report.findings.iter().any(|f| {
            f.disposition == "accepted_risk"
                && f.decision
                    .as_ref()
                    .and_then(|d| d.expires_on.as_ref())
                    .is_some_and(|date| expiry_day(date).is_ok_and(|day| now / 86_400 > day))
        }) {
            diagnostics.push("A recorded exception has expired; generate a new review.".into());
        }
        Ok(SavedReview {
            status: if diagnostics.is_empty() {
                "current"
            } else {
                "stale"
            }
            .into(),
            report: Some(report),
            diagnostics,
        })
    };
    read().unwrap_or_else(|e| SavedReview {
        status: "error".into(),
        report: None,
        diagnostics: vec![e.to_string()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_outdated_import_cannot_reuse_an_accepted_fingerprint() {
        let ready = imported_finding(
            "security",
            "CVE-1",
            "high",
            "Advisory",
            vec![],
            "ready",
            json!({"id":"CVE-1"}),
        )
        .unwrap();
        let stale = imported_finding(
            "security",
            "CVE-1",
            "high",
            "Advisory",
            vec![],
            "stale",
            json!({"id":"CVE-1"}),
        )
        .unwrap();
        assert_eq!(ready.id, stale.id);
        assert_ne!(ready.fingerprint, stale.fingerprint);
    }

    #[test]
    fn generate_review_includes_fitness_rule_category_and_requires_adr_on_accept_risk() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("domain")).unwrap();
        std::fs::create_dir_all(src.join("adapters")).unwrap();
        std::fs::write(src.join("domain/order.ts"), "import '../adapters/db';\n").unwrap();
        std::fs::write(src.join("adapters/db.ts"), "export const db = 1;\n").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            r#"
derive_layers = false
[project]
source_roots = ["src"]
languages = ["ts"]
exclude = []
[rules]
packs = ["clean-architecture"]
[review]
adr_required_on_accept_risk = false
"#,
        )
        .unwrap();
        let now = 1_793_232_000;
        let (mut report, _) = generate_review(dir.path(), None, None, now).unwrap();
        let fitness: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.category == "fitness_rule")
            .collect();
        assert!(!fitness.is_empty(), "expected fitness_rule review findings");
        let f = fitness[0];
        let fid = f.id.clone();
        assert!(fid.starts_with("fitness:clean-architecture/"), "{fid}");
        assert_eq!(f.evidence["pack"], "clean-architecture");
        assert_eq!(f.evidence["unmeasured"], false);
        assert!(!f.fingerprint.is_empty());

        let mut draft = ReviewDecision {
            id: fid.clone(),
            finding_ref: fid.clone(),
            finding_fingerprint: Some(f.fingerprint.clone()),
            decision: DecisionKind::AcceptRisk,
            author: "Reviewer".into(),
            note: "Temporary migration".into(),
            expires_on: Some("2027-01-01".into()),
            ..Default::default()
        };
        let doc = ReviewDecisionImport {
            schema_version: crate::review_register::IMPORT_SCHEMA,
            review_revision: report.revision.clone(),
            decision_revision: Some(report.decision_fingerprint.clone()),
            decisions: vec![draft.clone()],
        };
        let err = apply_review_decisions(
            dir.path(),
            &mut report,
            &serde_json::to_vec(&doc).unwrap(),
            now,
        )
        .expect_err("accept-risk on fitness:* without adr_link must fail");
        assert!(err.to_string().contains("adr_link"), "{err}");

        draft.adr_link = Some("docs/adr/0032.md".into());
        let doc = ReviewDecisionImport {
            schema_version: crate::review_register::IMPORT_SCHEMA,
            review_revision: report.revision.clone(),
            decision_revision: Some(report.decision_fingerprint.clone()),
            decisions: vec![draft],
        };
        apply_review_decisions(
            dir.path(),
            &mut report,
            &serde_json::to_vec(&doc).unwrap(),
            now,
        )
        .expect("accept-risk with adr_link succeeds");
        let updated = report.findings.iter().find(|x| x.id == fid).unwrap();
        assert_eq!(updated.disposition, "accepted_risk");
    }
}
