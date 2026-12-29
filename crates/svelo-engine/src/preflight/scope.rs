//! Request validation, Git/staged scope resolution, and graph target mapping
//! for `svelo preflight`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use svelo_core::{
    CanonicalPath, Finding, NodeId, NodeKind, PreflightEvidenceStatus, PreflightScope, SveloError,
};
use svelo_extract::{Lang, SourceFile, strip_root};

use crate::effective::AnalysisRun;
use crate::pipeline::{source_node_name, walk_files};
use crate::preflight_layers::{declared_packages, visible_module_name};

pub(super) const MAX_PREFLIGHT_TARGETS: usize = 256;
const MAX_SELECTOR_BYTES: usize = 1024;
const GIT_OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;

/// Input parameters for `build_preflight`. Exactly one mode must be active:
/// non-empty `targets`, `base = Some(...)`, or `staged = true`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightRequest {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub staged: bool,
}

pub(super) struct RawScope {
    pub(super) mode: String,
    pub(super) targets: Vec<String>,
    pub(super) base: Option<String>,
    pub(super) staged: bool,
    pub(super) unresolved: Vec<String>,
}

pub(super) fn validate_request(request: &PreflightRequest) -> Result<(), SveloError> {
    let modes =
        (!request.targets.is_empty()) as u8 + request.base.is_some() as u8 + request.staged as u8;
    if modes != 1 {
        return Err(SveloError::Analysis(
            "preflight requires exactly one input mode: targets, base, or staged".into(),
        ));
    }
    if request.targets.len() > MAX_PREFLIGHT_TARGETS {
        return Err(SveloError::Analysis(format!(
            "preflight accepts at most {MAX_PREFLIGHT_TARGETS} explicit targets"
        )));
    }
    for target in &request.targets {
        if target.len() > MAX_SELECTOR_BYTES || !normal_path(target) {
            return Err(SveloError::Analysis(format!(
                "invalid preflight target path: {target:?}"
            )));
        }
    }
    if let Some(base) = &request.base
        && !valid_git_ref(base)
    {
        return Err(SveloError::Analysis(format!(
            "invalid Git base reference: {base:?}"
        )));
    }
    Ok(())
}

fn normal_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\0')
        && !value.contains('\\')
        && Path::new(value)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn valid_git_ref(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SELECTOR_BYTES
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

pub(super) fn resolve_raw_scope(
    root: &Path,
    request: &PreflightRequest,
) -> Result<RawScope, SveloError> {
    if let Some(base) = &request.base {
        let diff = crate::change_context::changed_files(root, base)?;
        let (mut targets, mut unresolved) = (Vec::new(), Vec::new());
        for (file, status) in diff.files {
            if status == "D" {
                unresolved.push(file);
            } else {
                targets.push(file);
            }
        }
        return Ok(RawScope {
            mode: "base".into(),
            targets,
            base: Some(base.clone()),
            staged: false,
            unresolved,
        });
    }
    if request.staged {
        let (targets, unresolved) = staged_files(root)?;
        return Ok(RawScope {
            mode: "staged".into(),
            targets,
            base: None,
            staged: true,
            unresolved,
        });
    }
    let targets: BTreeSet<String> = request.targets.iter().cloned().collect();
    Ok(RawScope {
        mode: "targets".into(),
        targets: targets.into_iter().collect(),
        base: None,
        staged: false,
        unresolved: Vec::new(),
    })
}

fn staged_files(root: &Path) -> Result<(Vec<String>, Vec<String>), SveloError> {
    let top = run_git_bounded(root, &["rev-parse", "--show-toplevel"])?;
    let top = std::str::from_utf8(&top).map_err(|e| SveloError::Analysis(e.to_string()))?;
    let repo = Path::new(top.trim_end_matches('\n')).canonical()?;
    let rel = root
        .strip_prefix(&repo)
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    let rel_str = rel
        .to_str()
        .ok_or_else(|| SveloError::Analysis("project path is not UTF-8".into()))?;
    let pathspec = if rel_str.is_empty() { "." } else { rel_str };
    let bytes = run_git_bounded(
        &repo,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--no-renames",
            "--",
            pathspec,
        ],
    )?;
    parse_staged_diff(&bytes, rel)
}

fn parse_staged_diff(bytes: &[u8], rel: &Path) -> Result<(Vec<String>, Vec<String>), SveloError> {
    if bytes.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if !bytes.ends_with(&[0]) {
        return Err(SveloError::Analysis(
            "git staged diff output was not NUL-terminated".into(),
        ));
    }
    let fields: Vec<&str> = bytes[..bytes.len() - 1]
        .split(|b| *b == 0)
        .map(|s| std::str::from_utf8(s).map_err(|e| SveloError::Analysis(e.to_string())))
        .collect::<Result<_, _>>()?;
    if !fields.len().is_multiple_of(2) {
        return Err(SveloError::Analysis(
            "malformed NUL-delimited git staged diff".into(),
        ));
    }
    let (mut active, mut deleted) = (BTreeSet::new(), BTreeSet::new());
    for pair in fields.as_chunks::<2>().0 {
        let Some(within) = normalize_staged_entry(pair[1], rel)? else {
            continue;
        };
        if pair[0] == "D" {
            deleted.insert(within);
        } else {
            active.insert(within);
        }
    }
    Ok((active.into_iter().collect(), deleted.into_iter().collect()))
}

fn normalize_staged_entry(path: &str, rel: &Path) -> Result<Option<String>, SveloError> {
    if !normal_path(path) {
        return Err(SveloError::Analysis(
            "git staged diff returned a non-relative path".into(),
        ));
    }
    let within = Path::new(path)
        .strip_prefix(rel)
        .map_err(|e| SveloError::Analysis(e.to_string()))?;
    let within = within
        .to_str()
        .ok_or_else(|| SveloError::Analysis("staged path is not UTF-8".into()))?;
    if !normal_path(within)
        || within
            .split('/')
            .any(|part| part == ".svelo" || part == ".git")
    {
        return Ok(None);
    }
    Ok(Some(within.to_string()))
}

fn run_git_bounded(root: &Path, args: &[&str]) -> Result<Vec<u8>, SveloError> {
    let output = tempfile::NamedTempFile::new()?;
    let mut child = crate::git_cmd::git(root)
        .arg("--literal-pathspecs")
        .args(args)
        .stdout(output.reopen()?)
        .stderr(Stdio::null())
        .spawn()?;
    let status = svelo_flow_common::process::wait(
        &mut child,
        &[output.path()],
        Duration::from_secs(60),
        GIT_OUTPUT_LIMIT,
    )
    .map_err(|_| SveloError::Analysis("git preflight query timed out or failed".into()))?;
    if !status.success() {
        return Err(SveloError::Analysis(
            "could not inspect Git index for preflight".into(),
        ));
    }
    let mut file = output.into_file();
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(GIT_OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > GIT_OUTPUT_LIMIT {
        return Err(SveloError::Analysis(
            "git preflight output exceeded 64 MiB".into(),
        ));
    }
    Ok(bytes)
}

struct GraphFileIndex<'a> {
    by_name: BTreeMap<&'a str, NodeId>,
    file_to_node: BTreeMap<String, NodeId>,
    node_to_file: BTreeMap<NodeId, String>,
    /// Files whose language allows several namespaces per file.
    namespaced: Vec<(NodeId, SourceFile)>,
}

impl<'a> GraphFileIndex<'a> {
    fn build(root: &Path, run: &'a AnalysisRun) -> Result<Self, SveloError> {
        let by_name: BTreeMap<&'a str, NodeId> = run
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| (n.name.as_str(), n.id))
            .collect();
        let (mut file_to_node, mut node_to_file) = (BTreeMap::new(), BTreeMap::new());
        let mut namespaced = Vec::new();
        for file in walk_files(root, &run.config)? {
            let stripped = strip_root(&file.rel_path, &run.config.project.source_roots);
            if let Some(name) = source_node_name(&file, &stripped, Some(&run.source_names), None)?
                && let Some(&id) = by_name.get(name.as_str())
            {
                if matches!(file.lang, Lang::CSharp | Lang::Php) {
                    namespaced.push((id, file.clone()));
                }
                file_to_node.insert(file.rel_path.clone(), id);
                node_to_file.entry(id).or_insert(file.rel_path);
            }
        }
        Ok(Self {
            by_name,
            file_to_node,
            node_to_file,
            namespaced,
        })
    }

    fn lookup(&self, target: &str) -> Option<NodeId> {
        self.file_to_node
            .get(target)
            .copied()
            .or_else(|| self.by_name.get(target).copied())
    }
}

pub(super) struct TargetSet {
    pub(super) scope: PreflightScope,
    pub(super) node_ids: BTreeSet<NodeId>,
    pub(super) node_names: BTreeSet<String>,
    pub(super) test_targets: BTreeSet<String>,
    pub(super) view_nodes: BTreeSet<String>,
    pub(super) declared_packages: BTreeSet<String>,
    pub(super) files: BTreeSet<String>,
    pub(super) node_to_file: BTreeMap<NodeId, String>,
}

impl TargetSet {
    pub(super) fn map_to_graph(
        raw: RawScope,
        root: &Path,
        run: &AnalysisRun,
    ) -> Result<Self, SveloError> {
        let index = GraphFileIndex::build(root, run)?;
        let mut set = Self {
            scope: PreflightScope {
                mode: raw.mode,
                targets: raw.targets.clone(),
                base: raw.base,
                staged: raw.staged,
                unresolved_targets: raw.unresolved,
            },
            node_ids: BTreeSet::new(),
            node_names: BTreeSet::new(),
            test_targets: BTreeSet::new(),
            view_nodes: BTreeSet::new(),
            declared_packages: BTreeSet::new(),
            files: BTreeSet::new(),
            node_to_file: index.node_to_file.clone(),
        };
        for target in &raw.targets {
            set.register_target(target, root, run, &index);
        }
        let namespaced = index
            .namespaced
            .iter()
            .filter(|(id, _)| set.node_ids.contains(id));
        set.declared_packages = declared_packages(root, run, namespaced.map(|(_, file)| file));
        set.scope.unresolved_targets.sort();
        set.scope.unresolved_targets.dedup();
        Ok(set)
    }

    fn register_target(
        &mut self,
        target: &str,
        root: &Path,
        run: &AnalysisRun,
        index: &GraphFileIndex<'_>,
    ) {
        self.files.insert(target.to_string());
        if let Some(id) = index.lookup(target) {
            self.node_ids.insert(id);
            if let Some(name) = run.graph.node_name(id) {
                self.node_names.insert(name.to_string());
                self.test_targets.insert(name.to_string());
            } else {
                self.test_targets.insert(target.to_string());
            }
            if let Some(file) = self.node_to_file.get(&id) {
                self.files.insert(file.clone());
            }
            if let Some(view_name) =
                visible_module_name(&run.graph, id, run.config.modules.depth as usize)
            {
                self.view_nodes.insert(view_name);
            }
        } else {
            self.test_targets.insert(target.to_string());
            if !root
                .join(target)
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
            {
                self.scope.unresolved_targets.push(target.to_string());
            }
        }
    }

    pub(super) fn matches_finding(&self, finding: &Finding) -> bool {
        if !finding.evidence.is_empty() {
            let evidence_hit = finding
                .evidence
                .iter()
                .any(|ev| self.files.contains(&ev.file) || self.node_names.contains(&ev.file));
            if evidence_hit {
                return true;
            }
            return finding.nodes.iter().any(|n| self.node_names.contains(n));
        }
        finding
            .nodes
            .iter()
            .any(|n| self.node_names.contains(n) || self.view_nodes.contains(n))
    }

    pub(super) fn status_for_scope(&self) -> PreflightEvidenceStatus {
        if self.scope.unresolved_targets.is_empty() {
            PreflightEvidenceStatus::Ready
        } else {
            PreflightEvidenceStatus::Partial
        }
    }
}
