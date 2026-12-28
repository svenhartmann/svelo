//! Git diff selection, source-node inventory, and revision fingerprinting
//! helpers for `change_context`.

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::Serialize;
use sha2::{Digest, Sha256};
use svelo_core::{CanonicalPath, Config, Graph, NodeId, NodeKind, SveloError};
use svelo_extract::strip_root;

pub(super) fn invalid(message: impl ToString) -> SveloError {
    SveloError::Analysis(message.to_string())
}

// Hash JSON directly into the digest; large compiler models need no second
// full serialization buffer just to receive a context revision.
struct DigestWriter<'a>(&'a mut Sha256);
impl Write for DigestWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn hash_json(hash: &mut Sha256, value: &impl Serialize) -> Result<(), SveloError> {
    serde_json::to_writer(DigestWriter(hash), value).map_err(invalid)?;
    hash.update([0]);
    Ok(())
}

pub(crate) fn input_revision(
    root: &Path,
    loaded: &crate::config::LoadedConfig,
) -> Result<[u8; 32], SveloError> {
    let mut hash = Sha256::new();
    hash_json(&mut hash, &root.to_string_lossy())?;
    hash_json(&mut hash, &loaded.config)?;
    hash_json(&mut hash, &loaded.sources)?;
    hash.update(crate::cache::source_fingerprint(root, &loaded.config)?);
    hash_json(
        &mut hash,
        &svelo_semantic::semantic_fingerprints(root, &loaded.config),
    )?;
    // PHP symbol mappings also depend on composer.json when there is no
    // semantic provider for that language.
    match fs::read(root.join("composer.json")) {
        Ok(bytes) => {
            hash.update([1]);
            hash.update(bytes);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => hash.update([0]),
        Err(e) => return Err(e.into()),
    }
    Ok(hash.finalize().into())
}

pub(super) fn source_nodes(
    root: &Path,
    config: &Config,
    graph: &Graph,
    names: Option<&crate::pipeline::SourceNames>,
) -> Result<BTreeMap<String, Vec<NodeId>>, SveloError> {
    let mut nodes = BTreeMap::<&str, Vec<NodeId>>::new();
    for node in graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::File && !node.name.ends_with("/*"))
    {
        nodes.entry(&node.name).or_default().push(node.id);
    }
    for ids in nodes.values_mut() {
        ids.sort();
        ids.dedup();
    }
    let mut sources = BTreeMap::new();
    for file in crate::pipeline::walk_files(root, config)? {
        // Keep every physical source in the reference-path inventory even
        // when no concrete graph file represents it. Its stripped path can
        // collide with another source root and must still prevent guessing.
        let candidates = sources
            .entry(file.rel_path.clone())
            .or_insert_with(Vec::new);
        let stripped = strip_root(&file.rel_path, &config.project.source_roots);
        let Some(name) = crate::pipeline::source_node_name(&file, &stripped, names, None)? else {
            continue;
        };
        if let Some(ids) = nodes.get(name.as_str()) {
            candidates.extend(ids);
        }
    }
    Ok(sources)
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DiffSelection {
    pub(crate) commit: String,
    pub(crate) files: BTreeMap<String, String>,
}

pub(super) fn normal_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\0')
        && !value.contains('\\')
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn resolve_repo_and_commit(
    root: &Path,
    base: &str,
) -> Result<(PathBuf, String, String), SveloError> {
    let repository = git(root, &["rev-parse", "--show-toplevel"])?;
    let repository = std::str::from_utf8(&repository).map_err(invalid)?;
    let repository = Path::new(repository.strip_suffix('\n').unwrap_or(repository)).canonical()?;
    let relative = root.strip_prefix(&repository).map_err(invalid)?;
    let commit = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?;
    let commit = std::str::from_utf8(&commit).map_err(invalid)?.trim();
    if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid("Invalid Git commit identity."));
    }
    let relative = relative
        .to_str()
        .ok_or_else(|| invalid("Project path is not UTF-8."))?
        .to_owned();
    Ok((repository, relative, commit.to_owned()))
}

fn insert_changed_file(
    files: &mut BTreeMap<String, String>,
    name: &str,
    status: &str,
    relative: &str,
) -> Result<(), SveloError> {
    if !normal_path(name) {
        return Err(invalid("Git returned a non-relative file path."));
    }
    let within = Path::new(name).strip_prefix(relative).map_err(invalid)?;
    let within = within
        .to_str()
        .ok_or_else(|| invalid("Changed source path is not UTF-8."))?;
    if !normal_path(within) {
        return Err(invalid("Git file path escapes the selected project."));
    }
    // Tool-generated project artifacts are not source changes. Exclude
    // them even in repositories that have not installed .gitignore yet.
    if within
        .split('/')
        .any(|part| part == ".svelo" || part == ".git")
    {
        return Ok(());
    }
    files.insert(within.to_string(), status.to_string());
    Ok(())
}

pub(crate) fn changed_files(root: &Path, base: &str) -> Result<DiffSelection, SveloError> {
    let (repository, relative, commit) = resolve_repo_and_commit(root, base)?;
    let pathspec = if relative.is_empty() { "." } else { &relative };
    let names = git(&repository, &["config", "--null", "--list", "--name-only"])?;
    let overrides = crate::quality_gate::filter_driver_overrides(&names).map_err(invalid)?;
    let mut arguments: Vec<&str> = overrides
        .iter()
        .flat_map(|value| ["-c", value.as_str()])
        .collect();
    arguments.extend([
        "diff",
        "--ignore-submodules=dirty",
        "--no-ext-diff",
        "--no-textconv",
        "--name-status",
        "-z",
        "--no-renames",
        &commit,
        "--",
        pathspec,
    ]);
    let bytes = git(&repository, &arguments)?;
    let fields = nul_fields(&bytes)?;
    if !fields.len().is_multiple_of(2) {
        return Err(invalid("Invalid NUL-delimited Git diff."));
    }
    let mut files = BTreeMap::new();
    for pair in fields.as_chunks::<2>().0 {
        insert_changed_file(&mut files, pair[1], pair[0], &relative)?;
    }
    let untracked = git(
        &repository,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            pathspec,
        ],
    )?;
    for file in nul_fields(&untracked)? {
        insert_changed_file(&mut files, file, "?", &relative)?;
    }
    Ok(DiffSelection { commit, files })
}

fn nul_fields(bytes: &[u8]) -> Result<Vec<&str>, SveloError> {
    if bytes.is_empty() {
        return Ok(vec![]);
    }
    if !bytes.ends_with(&[0]) {
        return Err(invalid("Git listing is not NUL-terminated."));
    }
    bytes[..bytes.len() - 1]
        .split(|b| *b == 0)
        .map(|s| std::str::from_utf8(s).map_err(invalid))
        .collect()
}

/// Fixed, read-only Git operations; no user-controlled shell, diff driver,
/// filter driver, text converter or filesystem-monitor hook. Bound both time
/// and output.
fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, SveloError> {
    // A repo-wide reformat lists ~60k paths (several MiB); stay bounded anyway.
    const LIMIT: u64 = 64 * 1024 * 1024;
    let output = tempfile::NamedTempFile::new()?;
    let mut child = crate::git_cmd::git(root)
        .env_remove("GIT_INDEX_FILE")
        .arg("--literal-pathspecs")
        .args(args)
        .stdout(output.reopen()?)
        .stderr(Stdio::null())
        .spawn()?;
    let bound = Duration::from_secs(60);
    let status = match svelo_flow_common::process::wait(&mut child, &[output.path()], bound, LIMIT)
    {
        Ok(status) => status,
        Err(svelo_flow_common::process::Stop::Failed(error)) => return Err(error.into()),
        Err(_) => return Err(invalid("Git context query exceeded its time/output bound.")),
    };
    if !status.success() {
        return Err(invalid(
            "Could not resolve Git base or list changed files in this project.",
        ));
    }
    if output.as_file().metadata()?.len() > LIMIT {
        return Err(invalid("Git context listing exceeds 64 MiB."));
    }
    let mut output = output.into_file();
    output.seek(SeekFrom::Start(0))?;
    let mut bytes = vec![];
    output.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid("Git context listing exceeds 64 MiB."));
    }
    Ok(bytes)
}
