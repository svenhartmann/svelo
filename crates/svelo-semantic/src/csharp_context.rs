//! The build context of the C# fingerprint: project files, `global.json`,
//! lock files, assemblies in the tree and the package assemblies that
//! `project.assets.json` names. Assemblies enter by size and modification
//! time ([`crate::binary_stamp`]), text files by their bytes.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

const CONTEXT_FILE_LIMIT: u64 = 32 * 1024 * 1024;
const MAX_CONTEXT_FILES: usize = 4_096;
const MAX_PACKAGE_REFS: usize = 8_192;

pub(crate) fn part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub(crate) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > limit {
        return Err(format!("file exceeds {limit}-byte limit"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("file exceeds {limit}-byte limit"));
    }
    Ok(bytes)
}

/// Add every context file below `root` to `hash`.
pub(crate) fn hash_context(hash: &mut Sha256, root: &Path) -> Result<(), String> {
    let mut seen = HashSet::new();
    for path in context_files(root)? {
        part(
            hash,
            path.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .as_bytes(),
        );
        hash_context_file(hash, &path, &mut seen)?;
    }
    Ok(())
}

fn hash_context_file(
    hash: &mut Sha256,
    path: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let context = |e: String| format!("C# context {}: {e}", path.display());
    if path.extension().is_some_and(|e| e == "dll") {
        let meta = fs::metadata(path).map_err(|e| context(e.to_string()))?;
        crate::binary_stamp::stamp(hash, &meta);
        return Ok(());
    }
    let bytes = read_limited(path, CONTEXT_FILE_LIMIT).map_err(context)?;
    part(hash, &bytes);
    if path.file_name().is_some_and(|n| n == "project.assets.json") {
        for reference in package_reference_paths(&bytes) {
            part(hash, reference.to_string_lossy().as_bytes());
            hash_package_reference(hash, &reference, seen);
        }
    }
    Ok(())
}

/// Directories the context walk leaves out: build output, tool state, and
/// linked git worktrees (copies of a repository, e.g. `.claude/worktrees/*`,
/// whose `.git` file points into `.git/worktrees/<name>`). Submodules — even
/// inside a linked worktree, where `.git` points into
/// `.git/worktrees/<name>/modules/<submod>` — and nested clones are walked.
fn skipped_dir(path: &Path, name: &std::ffi::OsStr) -> bool {
    if matches!(
        name.to_str(),
        Some(".git" | ".svelo" | "bin" | "node_modules" | "target")
    ) {
        return true;
    }
    let git = path.join(".git");
    let linked = |text: Vec<u8>| {
        let text = String::from_utf8_lossy(&text).replace('\\', "/");
        let Some(rest) = text.trim().strip_prefix("gitdir:") else {
            return false;
        };
        let target = rest.trim().trim_end_matches('/');
        target.contains("/worktrees/") && !target.contains("/modules/")
    };
    fs::symlink_metadata(&git).is_ok_and(|m| m.is_file())
        && read_limited(&git, 4096).is_ok_and(linked)
}

/// The path comes from a repository file: only its metadata is read
/// ([`crate::binary_stamp`]). Projects share most packages: an assembly
/// already in `seen` adds a marker only (241 `project.assets.json` named 15k
/// references to 292 files on one solution).
fn hash_package_reference(hash: &mut Sha256, reference: &Path, seen: &mut HashSet<PathBuf>) {
    if !seen.insert(reference.to_path_buf()) {
        part(hash, b"seen");
        return;
    }
    match fs::metadata(reference) {
        Ok(metadata) if metadata.is_file() => crate::binary_stamp::stamp(hash, &metadata),
        Ok(_) => part(hash, b"not-a-file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => part(hash, b"missing"),
        Err(error) => part(hash, format!("unreadable:{error}").as_bytes()),
    }
}

fn collect_target_refs(
    value: &Value,
    folders: &serde_json::Map<String, Value>,
    target: &serde_json::Map<String, Value>,
    paths: &mut std::collections::BTreeSet<PathBuf>,
) {
    for (name, entry) in target {
        let library = &value["libraries"][name];
        if library["type"] != "package" {
            continue;
        }
        let Some(references) = entry["compile"].as_object() else {
            continue;
        };
        let fallback = name.to_lowercase();
        let directory = library["path"].as_str().unwrap_or(&fallback);
        for reference in references.keys().filter(|p| !p.ends_with("/_._")) {
            for folder in folders.keys() {
                if paths.len() >= MAX_PACKAGE_REFS {
                    return;
                }
                paths.insert(Path::new(folder).join(directory).join(reference));
            }
        }
    }
}

fn package_reference_paths(bytes: &[u8]) -> Vec<PathBuf> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let Some(folders) = value["packageFolders"].as_object() else {
        return Vec::new();
    };
    let Some(targets) = value["targets"].as_object() else {
        return Vec::new();
    };
    let mut paths = std::collections::BTreeSet::new();
    for target in targets.values().filter_map(Value::as_object) {
        collect_target_refs(&value, folders, target, &mut paths);
        if paths.len() >= MAX_PACKAGE_REFS {
            break;
        }
    }
    paths.into_iter().collect()
}

fn is_context_file(path: &Path, name: &std::ffi::OsStr) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    matches!(
        extension,
        Some("csproj" | "props" | "targets" | "sln" | "dll")
    ) || matches!(
        name.to_str(),
        Some("project.assets.json" | "global.json" | "packages.lock.json")
    )
}

fn context_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while files.len() < MAX_CONTEXT_FILES
        && let Some(directory) = pending.pop()
    {
        let mut entries = fs::read_dir(directory)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for entry in entries {
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            if kind.is_dir() && !skipped_dir(&path, &name) {
                subdirs.push(path);
            } else if kind.is_file() && is_context_file(&path, &name) {
                files.push(path);
                if files.len() >= MAX_CONTEXT_FILES {
                    break;
                }
            }
        }
        subdirs.reverse();
        pending.extend(subdirs);
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A linked worktree is a copy of a repository and left out; a submodule
    /// (also a `.git` file) and a nested clone (a `.git` directory) are part
    /// of the build and walked.
    #[test]
    fn worktrees_are_skipped_but_submodules_are_walked() {
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let path = root.path().join(name);
            fs::create_dir_all(&path).unwrap();
            path
        };
        fs::write(dir("wt").join(".git"), "gitdir: /repo/.git/worktrees/wt").unwrap();
        fs::write(dir("libs").join(".git"), "gitdir: ../.git/modules/libs").unwrap();
        fs::write(
            dir("wt-sub").join(".git"),
            "gitdir: ../../.git/worktrees/wt/modules/wt-sub",
        )
        .unwrap();
        fs::create_dir_all(dir("vendor").join(".git")).unwrap();
        let name = |p: &Path| p.file_name().unwrap().to_owned();
        assert!(skipped_dir(
            &root.path().join("wt"),
            &name(&root.path().join("wt"))
        ));
        assert!(!skipped_dir(
            &root.path().join("libs"),
            &name(&root.path().join("libs"))
        ));
        assert!(!skipped_dir(
            &root.path().join("wt-sub"),
            &name(&root.path().join("wt-sub"))
        ));
        assert!(!skipped_dir(
            &root.path().join("vendor"),
            &name(&root.path().join("vendor"))
        ));
    }
}
