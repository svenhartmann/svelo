//! Rust edges of changed files, from the full check's own resolver on a subset.
//!
//! The subset is every Rust file of each changed file's crate, plus every crate
//! carrying a package name whose dependency identifier occurs in the changed text.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path};

use svelo_core::{Edge, NodeId, Ref, SveloError};
use svelo_extract::strip_root;
use svelo_semantic::rust_imports;
use svelo_semantic::scanned_file::ScannedFile;

use crate::pipeline::{crate_directory, read_manifest};

/// One unresolved import encountered during incremental resolution.
#[derive(Debug, Clone)]
pub(crate) struct PatchDiagnostic {
    pub(crate) file: String,
    pub(crate) line: Option<u32>,
    pub(crate) message: String,
}

/// One changed Rust file that is still on disk.
pub(crate) struct ChangedRust<'a> {
    pub(crate) node_id: NodeId,
    pub(crate) rel_path: &'a str,
    pub(crate) stripped: &'a str,
    pub(crate) text: &'a str,
}

#[derive(Default)]
pub(crate) struct RustPatch {
    /// Outgoing edges of the changed files.
    pub(crate) edges: Vec<Edge>,
    /// Changed files that do not parse; their cached edges stay.
    pub(crate) unparsed: BTreeSet<NodeId>,
    pub(crate) diagnostics: Vec<PatchDiagnostic>,
}

/// Whether the full check's walk would read `rel_path`: a regular file below
/// `root`, reached without `..` or any symlink.
pub(crate) fn is_walked(root: &Path, rel_path: &str) -> bool {
    let mut path = root.to_path_buf();
    let mut is_file = false;
    for component in Path::new(rel_path).components() {
        let Component::Normal(name) = component else {
            return false;
        };
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_symlink() => is_file = meta.is_file(),
            _ => return false,
        }
    }
    is_file
}

pub(crate) fn patch_rust(
    root: &Path,
    cached: &[&str],
    changed: &[ChangedRust],
    source_roots: &[String],
    node_of: &HashMap<String, NodeId>,
) -> Result<RustPatch, SveloError> {
    if changed.is_empty() {
        return Ok(RustPatch::default());
    }
    let files: Vec<ScannedFile> = subset(root, cached, changed)
        .into_iter()
        .map(|rel| scanned(rel, source_roots))
        .collect();
    let (edges, warnings) = rust_imports::edges(root, &files)?;
    let mut patch = RustPatch::default();
    report(changed, &warnings, &mut patch);
    let from_changed: BTreeSet<NodeId> = changed.iter().map(|f| f.node_id).collect();
    let mut grouped: BTreeMap<(NodeId, NodeId), Vec<Ref>> = BTreeMap::new();
    for (from, to, evidence) in edges {
        let (Some(&from), Some(&to)) = (node_of.get(&from), node_of.get(&to)) else {
            continue;
        };
        if from != to && from_changed.contains(&from) && !patch.unparsed.contains(&from) {
            grouped.entry((from, to)).or_default().push(evidence);
        }
    }
    patch.edges = grouped
        .into_iter()
        .map(|((from, to), mut refs)| {
            refs.sort_by_key(|r| r.line);
            let count = Some(refs.len() as u64);
            Edge {
                from,
                to,
                count,
                refs,
            }
        })
        .collect();
    Ok(patch)
}

fn scanned(rel_path: &str, source_roots: &[String]) -> ScannedFile {
    let stripped = strip_root(rel_path, source_roots);
    ScannedFile {
        rel_path: rel_path.to_string(),
        node_name: stripped.clone(),
        stripped,
        prefix: String::new(),
        lang: "rs",
        extraction: Default::default(),
    }
}

/// The resolver's parse and unresolved-import warnings about changed files.
fn report(changed: &[ChangedRust], warnings: &[String], patch: &mut RustPatch) {
    let by_name: HashMap<&str, &ChangedRust> = changed.iter().map(|f| (f.stripped, f)).collect();
    for warning in warnings {
        let parse = warning
            .strip_prefix("Rust import analysis could not parse ")
            .and_then(|rest| rest.split_once(": "))
            .map(|(name, _)| (name, None));
        let unresolved = || {
            let (name, rest) = warning.split_once("` in ")?.1.split_once(" (line ")?;
            Some((name, rest.split_once(')')?.0.parse().ok()))
        };
        let Some((name, line)) = parse.or_else(unresolved) else {
            continue;
        };
        let Some(file) = by_name.get(name) else {
            continue;
        };
        if parse.is_some() {
            patch.unparsed.insert(file.node_id);
        }
        patch.diagnostics.push(PatchDiagnostic {
            file: file.rel_path.to_string(),
            line,
            message: warning.clone(),
        });
    }
}

fn subset<'a>(root: &Path, cached: &[&'a str], changed: &[ChangedRust<'a>]) -> BTreeSet<&'a str> {
    let all: BTreeSet<&'a str> = cached
        .iter()
        .copied()
        .chain(changed.iter().map(|f| f.rel_path))
        .filter(|rel| rel.ends_with(".rs"))
        .collect();
    let mut crates = BTreeSet::new();
    // Files outside `src` (tests, build scripts) take their directory along.
    let mut loose = BTreeSet::new();
    for file in changed {
        match crate_directory(file.rel_path) {
            Some(directory) => {
                crates.insert(directory);
            }
            None => loose.extend(Path::new(file.rel_path).parent()),
        }
    }
    crates.extend(dependency_crates(root, &all, &crates, changed));
    all.into_iter()
        .filter(|rel| {
            crate_directory(rel).is_some_and(|d| crates.contains(d))
                || loose.iter().any(|d| Path::new(rel).starts_with(d))
        })
        .filter(|rel| is_walked(root, rel))
        .collect()
}

/// Every directory of each package the changed text may depend on, so that a
/// duplicate package name stays ambiguous.
fn dependency_crates<'a>(
    root: &Path,
    all: &BTreeSet<&'a str>,
    own: &BTreeSet<&Path>,
    changed: &[ChangedRust],
) -> Vec<&'a Path> {
    let mut packages = BTreeSet::new();
    for manifest in own.iter().filter_map(|d| read_manifest(root, d)) {
        for (ident, package) in manifest.dependencies {
            if changed.iter().any(|f| f.text.contains(&ident)) {
                packages.insert(package);
            }
        }
    }
    if packages.is_empty() {
        return Vec::new();
    }
    let directories: BTreeSet<&'a Path> = all.iter().filter_map(|f| crate_directory(f)).collect();
    directories
        .into_iter()
        .filter(|d| read_manifest(root, d).is_some_and(|m| packages.contains(&m.package)))
        .collect()
}
