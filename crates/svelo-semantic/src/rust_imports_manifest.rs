//! The Cargo manifests that decide crate edges.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use sha2::{Digest, Sha256};

const MANIFEST_LIMIT: u64 = 1024 * 1024;

pub struct Manifest {
    pub package: String,
    /// Identifier used in code → local package it names.
    pub dependencies: BTreeMap<String, String>,
}
/// The package directory of a source file: the parent of its `src` ancestor.
pub fn crate_directory(file: &str) -> Option<&Path> {
    Path::new(file)
        .ancestors()
        .skip(1)
        .find(|dir| dir.file_name().is_some_and(|name| name == "src"))?
        .parent()
}
pub fn read_manifest(root: &Path, directory: &Path) -> Option<Manifest> {
    let path = directory.join("Cargo.toml");
    let bytes =
        svelo_flow_common::project_files::read_repo_file(root, &path, MANIFEST_LIMIT).ok()?;
    let table: toml::Table = std::str::from_utf8(&bytes).ok()?.parse().ok()?;
    let package = table.get("package")?.get("name")?.as_str()?.to_owned();
    // A binary reaches its own library under the package name.
    let mut dependencies = BTreeMap::from([(package.replace('-', "_"), package.clone())]);
    let declared = table.get("dependencies").and_then(|d| d.as_table());
    for (key, value) in declared.into_iter().flatten() {
        let workspace = value.get("workspace").and_then(|w| w.as_bool()) == Some(true);
        if workspace || value.get("path").is_some() {
            let target = value.get("package").and_then(|p| p.as_str()).unwrap_or(key);
            dependencies.insert(key.replace('-', "_"), target.to_owned());
        }
    }
    Some(Manifest {
        package,
        dependencies,
    })
}
/// Hash the manifests that decide crate edges for these Rust sources.
pub fn hash_manifests<'a>(
    root: &Path,
    rust_files: impl Iterator<Item = &'a str>,
    hash: &mut Sha256,
) {
    let directories: BTreeSet<_> = rust_files.filter_map(crate_directory).collect();
    for directory in directories {
        let path = directory.join("Cargo.toml");
        if let Ok(bytes) =
            svelo_flow_common::project_files::read_repo_file(root, &path, MANIFEST_LIMIT)
        {
            hash.update(path.to_string_lossy().as_bytes());
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
    }
}
