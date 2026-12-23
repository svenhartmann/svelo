//! Rust edges of changed files, from the full check's own resolver on a subset.
//!
//! The subset is every Rust file of each changed file's crate, plus every crate
//! carrying a package name whose dependency identifier occurs in the changed
//! text, plus the module trees of those files: `mod` edges of the cached graph
//! and `#[path]` targets of the changed text.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path};
use std::time::Instant;

use svelo_core::{Edge, Graph, NodeId, Ref, SveloError};
use svelo_extract::strip_root;
use svelo_semantic::rust_imports;
use svelo_semantic::scanned_file::ScannedFile;

use crate::cache::CacheEntry;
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
    /// Files that do not parse; cached edges from and to them stay.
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

/// `None` once `deadline` passes while the subset is parsed.
pub(crate) fn patch_rust(
    root: &Path,
    entry: &CacheEntry,
    changed: &[ChangedRust],
    source_roots: &[String],
    node_of: &HashMap<String, NodeId>,
    deadline: Option<Instant>,
) -> Result<Option<RustPatch>, SveloError> {
    if changed.is_empty() {
        return Ok(Some(RustPatch::default()));
    }
    let Some(subset_files) = subset(root, entry, changed, deadline) else {
        return Ok(None);
    };
    let files: Vec<ScannedFile> = subset_files
        .into_iter()
        .map(|rel| scanned(rel, source_roots))
        .collect();
    let Some((edges, warnings)) = rust_imports::edges_until(root, &files, deadline)? else {
        return Ok(None);
    };
    let mut patch = RustPatch::default();
    report(&files, changed, &warnings, node_of, &mut patch);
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
    Ok(Some(patch))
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

/// The resolver's warnings: parse errors and glob-limit cutoffs of any subset
/// file, plus unresolved imports of changed files.
pub(crate) fn report(
    files: &[ScannedFile],
    changed: &[ChangedRust],
    warnings: &[String],
    node_of: &HashMap<String, NodeId>,
    patch: &mut RustPatch,
) {
    let paths: HashMap<&str, &str> = files
        .iter()
        .map(|f| (f.stripped.as_str(), f.rel_path.as_str()))
        .collect();
    let changed: BTreeSet<&str> = changed.iter().map(|f| f.stripped).collect();
    for warning in warnings {
        let parse = warning
            .strip_prefix("Rust import analysis could not parse ")
            .and_then(|rest| rest.split_once(": "))
            .map(|(name, _)| (name, None));
        let glob_limit = || {
            warning
                .strip_prefix("Rust import analysis stopped expanding glob imports in ")
                .and_then(|rest| rest.split_once(": "))
                .map(|(name, _)| (name, None))
        };
        let unresolved = || {
            let (name, rest) = warning.split_once("` in ")?.1.split_once(" (line ")?;
            let line = rest.split_once(')')?.0.parse().ok();
            changed.contains(name).then_some((name, line))
        };
        let Some((name, line)) = parse.or_else(glob_limit).or_else(unresolved) else {
            continue;
        };
        let Some(file) = paths.get(name) else {
            continue;
        };
        if parse.is_some() {
            patch.unparsed.extend(node_of.get(name));
        }
        patch.diagnostics.push(PatchDiagnostic {
            file: (*file).to_string(),
            line,
            message: warning.clone(),
        });
    }
}

/// Files joined by a `mod name;` edge of the cached graph, in both directions.
fn mod_links<'a>(
    graph: &'a Graph,
    source_names: impl Iterator<Item = (&'a str, &'a str)>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut paths: HashMap<&str, Vec<&str>> = HashMap::new();
    for (rel, node_name) in source_names {
        paths.entry(node_name).or_default().push(rel);
    }
    let of = |id| graph.node_name(id).and_then(|name| paths.get(name));
    let mut links: HashMap<&str, Vec<&str>> = HashMap::new();
    let is_mod = |r: &Ref| r.raw.starts_with("mod ") && r.raw.ends_with(';');
    for edge in graph.edges.iter().filter(|e| e.refs.iter().any(is_mod)) {
        let (Some(from), Some(to)) = (of(edge.from), of(edge.to)) else {
            continue;
        };
        for &a in from {
            for &b in to {
                links.entry(a).or_default().push(b);
                links.entry(b).or_default().push(a);
            }
        }
    }
    links
}

/// Files named by `#[path = "…"]` in a changed file, relative to its
/// directory as the resolver reads them.
fn path_targets<'a>(file: &ChangedRust<'a>) -> impl Iterator<Item = String> + 'a {
    let rel_path = file.rel_path;
    file.text.split("#[path").skip(1).filter_map(move |rest| {
        let value = rest.trim_start().strip_prefix('=')?.split('"').nth(1)?;
        let mut parts: Vec<&str> = rel_path.split('/').collect();
        parts.pop();
        for part in value.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    parts.pop()?;
                }
                other => parts.push(other),
            }
        }
        Some(parts.join("/"))
    })
}

/// Add every file of `all` whose module tree touches `selected`.
fn module_closure<'a>(
    selected: &mut BTreeSet<&'a str>,
    all: &BTreeSet<&'a str>,
    links: &HashMap<&'a str, Vec<&'a str>>,
) {
    let mut open: Vec<&'a str> = selected.iter().copied().collect();
    while let Some(file) = open.pop() {
        for next in links.get(file).into_iter().flatten() {
            if let Some(&next) = all.get(next)
                && selected.insert(next)
            {
                open.push(next);
            }
        }
    }
}

fn subset<'a>(
    root: &Path,
    entry: &'a CacheEntry,
    changed: &[ChangedRust<'a>],
    deadline: Option<Instant>,
) -> Option<BTreeSet<&'a str>> {
    if deadline.is_some_and(|d| Instant::now() >= d) {
        return None;
    }
    let all: BTreeSet<&'a str> = entry
        .source_names
        .keys()
        .map(String::as_str)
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
    crates.extend(dependency_crates(root, &all, &crates, changed, deadline)?);
    let mut selected: BTreeSet<&'a str> = all
        .iter()
        .copied()
        .filter(|rel| {
            crate_directory(rel).is_some_and(|d| crates.contains(d))
                || loose.iter().any(|d| Path::new(rel).starts_with(d))
        })
        .collect();
    let targets = changed.iter().flat_map(path_targets);
    selected.extend(targets.filter_map(|target| all.get(target.as_str()).copied()));
    let names = entry.source_names.iter();
    let links = mod_links(&entry.graph, names.map(|(r, n)| (r.as_str(), n.as_str())));
    module_closure(&mut selected, &all, &links);
    selected.retain(|rel| is_walked(root, rel));
    Some(selected)
}

/// Every directory of each package the changed text may depend on, so that a
/// duplicate package name stays ambiguous.
fn dependency_crates<'a>(
    root: &Path,
    all: &BTreeSet<&'a str>,
    own: &BTreeSet<&Path>,
    changed: &[ChangedRust],
    deadline: Option<Instant>,
) -> Option<Vec<&'a Path>> {
    let mut idents: HashSet<&str> = HashSet::new();
    for file in changed {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return None;
        }
        idents.extend(
            file.text
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|tok| !tok.is_empty()),
        );
    }
    let mut packages = BTreeSet::new();
    for manifest in own.iter().filter_map(|d| read_manifest(root, d)) {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return None;
        }
        for (ident, package) in manifest.dependencies {
            if idents.contains(ident.as_str()) {
                packages.insert(package);
            }
        }
    }
    if packages.is_empty() {
        return Some(Vec::new());
    }
    let directories: BTreeSet<&'a Path> = all.iter().filter_map(|f| crate_directory(f)).collect();
    Some(
        directories
            .into_iter()
            .filter(|d| read_manifest(root, d).is_some_and(|m| packages.contains(&m.package)))
            .collect(),
    )
}
