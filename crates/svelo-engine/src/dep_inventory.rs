//! External dependency inventory (R22).
//!
//! Counts external dependencies from lockfiles and manifests found under
//! the project root: `Cargo.lock`, `package-lock.json` / `yarn.lock` /
//! `pnpm-lock.yaml`, `requirements*.txt` / `pyproject.toml` /
//! `poetry.lock` / `uv.lock`, `composer.json` / `composer.lock`,
//! `pom.xml` / `gradle.lockfile`, `*.csproj` / `packages.lock.json`,
//! `go.mod`. A lockfile supersedes its manifest in the same directory.
//! The same parse feeds the SBOM (ADR 0016).
//! `version` is `Some` only where the file pins one (lockfiles, `==`
//! pins, explicit `<version>`); constraint-only manifests keep `None` —
//! a constraint is not a resolved version.
//!
//! Staleness v1 reads explicitly imported registry metadata from
//! `.svelo/dep-meta.json` (versioned schema, producer unverified
//! like every other import):
//!
//! ```json
//! {"version": 1, "packages": [{"ecosystem": "cargo", "name": "serde", "latest": "1.0.219"}]}
//! ```
//!
//! Without metadata every `stale` stays `None` and `stale_count` is
//! `None` — a missing registry lookup is never "fresh". Dependencies
//! without a version can never be marked stale either: there is nothing
//! to compare against.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::lockfiles::{Dep, csproj_deps, dep, lockfile_deps, scope};

use svelo_core::Excludes;
/// The inventory types live in core (the `Graph` payload field needs
/// them there); re-exported so engine consumers keep a single import site.
pub use svelo_core::{DependencyInventory, ExternalDependency};

/// Ecosystems counted as dependencies of the project itself (a
/// requirement of one dependency is not an external dependency of us).
const PLATFORM_PREFIXES: &[&str] = &["php", "ext-"];

/// One entry of the imported `.svelo/dep-meta.json`.
#[derive(Debug, Clone, Deserialize)]
struct MetaEntry {
    ecosystem: String,
    name: String,
    latest: String,
}

#[derive(Debug, Deserialize)]
struct MetaFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    packages: Vec<MetaEntry>,
}

const META_REL_PATH: &str = ".svelo/dep-meta.json";

/// Upper bound for one manifest, lockfile or the metadata import; large
/// monorepo lockfiles stay well below it.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Read a repository file without following symlinks (a linked manifest
/// could point outside the root and leak its lines into the SBOM).
fn read_text(root: &Path, relative: &Path) -> std::io::Result<String> {
    let bytes = svelo_flow_common::project_files::read_repo_file(root, relative, MAX_BYTES)?;
    String::from_utf8(bytes).map_err(|_| std::io::ErrorKind::InvalidData.into())
}

/// Directories that never contain first-party manifests; `fixtures` and
/// `testdata` (Go) are test data and `.claude` holds agent worktrees
/// (copies of the project). `src/test` is skipped in [`find_manifests`].
const SKIP_DIRS: &[&str] = &[
    ".svelo",
    ".claude",
    ".git",
    ".hg",
    ".venv",
    "build",
    "dist",
    "fixtures",
    "node_modules",
    "out",
    "target",
    "testdata",
    "vendor",
    "venv",
];

/// Manifests that a lockfile in the same directory supersedes: the lock
/// has the resolved versions, the manifest only constraints.
const SUPERSEDED_BY: &[(&str, &[&str])] = &[
    ("composer.json", &["composer.lock"]),
    ("pyproject.toml", &["poetry.lock", "uv.lock"]),
    ("requirements", &["poetry.lock", "uv.lock"]),
    (".csproj", &["packages.lock.json"]),
];

fn is_excluded(root: &Path, path: &Path, is_dir: bool, excludes: Option<&Excludes>) -> bool {
    excludes.is_some_and(|ex| {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        ex.is_match(&rel, is_dir)
    })
}

fn known_manifest(name: &str) -> Option<&'static str> {
    match name {
        "Cargo.lock" => Some("cargo"),
        "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" => Some("npm"),
        "pyproject.toml" | "poetry.lock" | "uv.lock" => Some("pypi"),
        "composer.json" | "composer.lock" => Some("composer"),
        "pom.xml" | "gradle.lockfile" => Some("maven"),
        "packages.lock.json" => Some("nuget"),
        "go.mod" => Some("golang"),
        other if other.ends_with(".csproj") => Some("nuget"),
        other if other.starts_with("requirements") && other.ends_with(".txt") => Some("pypi"),
        _ => None,
    }
}

fn is_superseded(root: &Path, path: &Path, name: &str, excludes: Option<&Excludes>) -> bool {
    SUPERSEDED_BY.iter().any(|(manifest, locks)| {
        (name.starts_with(manifest) || name.ends_with(manifest))
            && locks.iter().any(|lock| {
                let lock_path = path.with_file_name(lock);
                !is_excluded(root, &lock_path, false, excludes)
                    && std::fs::symlink_metadata(&lock_path).is_ok_and(|m| m.is_file())
            })
    })
}

fn walk_manifests(
    root: &Path,
    dir: &Path,
    excludes: Option<&Excludes>,
    out: &mut Vec<(String, PathBuf)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let is_dir = file_type.is_dir();
        if is_excluded(root, &path, is_dir, excludes) {
            continue;
        }
        if is_dir {
            // Maven/Gradle test sources (`src/test/resources/…`) are test data.
            let test_sources = name == "test" && dir.ends_with("src");
            if !SKIP_DIRS.contains(&name) && !test_sources {
                dirs.push(path);
            }
        } else if file_type.is_file()
            && let Some(eco) = known_manifest(name)
            && !is_superseded(root, &path, name, excludes)
        {
            out.push((eco.to_string(), path));
        }
    }
    dirs.sort();
    for sub in dirs {
        walk_manifests(root, &sub, excludes, out);
    }
}

/// Find every manifest below `root` (build artifacts, dependency caches,
/// configured excludes and test data skipped, symlinks neither followed nor
/// read, so the walk cannot loop or leave the root), deterministic order by
/// path.
fn find_manifests(root: &Path, exclude: &[String]) -> Vec<(String, PathBuf)> {
    let compiled = (!exclude.is_empty())
        .then(|| Excludes::new(exclude).ok())
        .flatten()
        .filter(|ex| !ex.is_empty());
    let mut found = Vec::new();
    walk_manifests(root, root, compiled.as_ref(), &mut found);
    found.sort();
    found
}

/// Split a PEP 508 requirement like `requests[oauth]>=2.28,<3` into
/// name and (for `==` pins) exact version. Constraints are not resolved
/// versions, so only `==` yields `Some`.
fn requirement_split(line: &str) -> Option<Dep> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with('-') {
        return None;
    }
    let name_end = line
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '.')
        .unwrap_or(line.len());
    let name = &line[..name_end];
    if name.is_empty() {
        return None;
    }
    let rest = line[name_end..].trim_start();
    let version = rest
        .strip_prefix("==")
        .map(|tail| {
            tail.split([',', ';', ' ', '#'])
                .next()
                .unwrap_or("")
                .to_string()
        })
        .filter(|v| !v.is_empty());
    Some(dep(name, version))
}

fn requirements_txt_deps(text: &str) -> Vec<Dep> {
    text.lines().filter_map(requirement_split).collect()
}

fn pyproject_deps(text: &str) -> Vec<Dep> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    table
        .get("project")
        .and_then(|project| project.get("dependencies"))
        .and_then(toml::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(toml::Value::as_str)
                .filter_map(requirement_split)
                .collect()
        })
        .unwrap_or_default()
}

/// `composer.json` `require` map; platform requirements (`php`, `ext-*`)
/// are environment facts, not dependencies. Constraints are not
/// resolved versions → `version: None`.
fn composer_deps(text: &str) -> Vec<Dep> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    root.get("require")
        .and_then(serde_json::Value::as_object)
        .map(|require| {
            require
                .keys()
                .filter(|name| !PLATFORM_PREFIXES.iter().any(|p| name.starts_with(p)))
                .map(|name| dep(name.clone(), None))
                .collect()
        })
        .unwrap_or_default()
}

/// `pom.xml` `<dependencies>/<dependency>` entries. `dependencyManagement`
/// and plugin dependencies are excluded — they do not ship with the
/// artifact. `<scope>test</scope>` is optional.
fn pom_deps(text: &str) -> Vec<Dep> {
    let Ok(document) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    let mut deps = Vec::new();
    // `root()` is the document node; the <project>/<dependencies>
    // elements are among its descendants.
    for dependencies in document
        .descendants()
        .filter(|n| n.has_tag_name("dependencies"))
    {
        for dependency in dependencies
            .children()
            .filter(|n| n.has_tag_name("dependency"))
        {
            let child = |tag: &str| {
                dependency
                    .children()
                    .find(|n| n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
            };
            let (Some(group), Some(artifact)) = (child("groupId"), child("artifactId")) else {
                continue;
            };
            deps.push(Dep {
                scope: scope(child("scope").as_deref() == Some("test")),
                ..dep(format!("{group}:{artifact}"), child("version"))
            });
        }
    }
    deps
}

fn deps_for(eco: &str, root: &Path, path: &Path) -> Vec<Dep> {
    let Ok(text) = read_text(root, path.strip_prefix(root).unwrap_or(path)) else {
        return Vec::new();
    };
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if let Some(deps) = lockfile_deps(name, text) {
        return deps;
    }
    match (eco, name) {
        ("pypi", file) if file.starts_with("requirements") => requirements_txt_deps(text),
        ("pypi", _) => pyproject_deps(text),
        ("composer", _) => composer_deps(text),
        ("maven", _) => pom_deps(text),
        ("nuget", _) => csproj_deps(text),
        _ => Vec::new(),
    }
}

/// Every supported manifest below `root` with its project-relative path
/// and the dependencies it states, in path order.
#[allow(dead_code)]
pub(crate) fn manifest_deps(root: &Path) -> Vec<(String, String, Vec<Dep>)> {
    manifest_deps_with_excludes(root, &[])
}

/// Like [`manifest_deps`], skipping directories and manifests matched by
/// `exclude` (`[project].exclude` globs).
pub(crate) fn manifest_deps_with_excludes(
    root: &Path,
    exclude: &[String],
) -> Vec<(String, String, Vec<Dep>)> {
    find_manifests(root, exclude)
        .into_iter()
        .map(|(eco, path)| {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            let deps = deps_for(&eco, root, &path);
            (eco, relative, deps)
        })
        .collect()
}

/// Read the imported registry metadata; `None` when absent. A corrupt
/// file is reported in `notes` and treated as absent — staleness stays
/// unknown, the inventory itself does not fail.
fn load_meta(root: &Path, notes: &mut Vec<String>) -> Option<BTreeMap<(String, String), String>> {
    let text = match read_text(root, Path::new(META_REL_PATH)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            notes.push(format!(
                "{META_REL_PATH}: unreadable ({err}): staleness unknown"
            ));
            return None;
        }
    };
    match serde_json::from_str::<MetaFile>(&text) {
        Ok(meta) if meta.version == 1 => Some(
            meta.packages
                .into_iter()
                .map(|entry| ((entry.ecosystem, entry.name), entry.latest))
                .collect(),
        ),
        Ok(meta) => {
            notes.push(format!(
                "{META_REL_PATH}: unsupported schema version {} (expected 1): staleness unknown",
                meta.version
            ));
            None
        }
        Err(err) => {
            notes.push(format!(
                "{META_REL_PATH}: corrupt ({err}): fix or remove the file, staleness unknown"
            ));
            None
        }
    }
}

/// Build the inventory from the lockfiles and manifests below `root`.
/// Deterministic: dependencies sorted, notes in manifest order.
/// PEP 503 normalised PyPI name: lowercase, runs of `-`, `_` and `.` become one `-`.
/// uv.lock and newer poetry.lock write it, older locks the display name.
pub(crate) fn pep503(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

pub fn dependency_inventory(root: &Path) -> DependencyInventory {
    dependency_inventory_with_excludes(root, &[])
}

/// Like [`dependency_inventory`], skipping directories and manifests matched
/// by `exclude` (`[project].exclude` globs).
pub fn dependency_inventory_with_excludes(root: &Path, exclude: &[String]) -> DependencyInventory {
    let mut notes = Vec::new();
    // Keyed by the PEP 503 name for PyPI (`zope.interface` = `zope-interface`);
    // the value keeps the first spelling seen.
    let mut seen: BTreeMap<(String, String, Option<String>), String> = BTreeMap::new();

    for (eco, relative, entries) in manifest_deps_with_excludes(root, exclude) {
        if entries.is_empty() {
            notes.push(format!(
                "{relative}: no dependencies counted (empty or unparseable)"
            ));
            continue;
        }
        for Dep { name, version, .. } in entries {
            let key = if eco == "pypi" {
                pep503(&name)
            } else {
                name.clone()
            };
            seen.entry((eco.clone(), key, version)).or_insert(name);
        }
        notes.push(format!("{relative}: {eco}"));
    }
    finalize_inventory(root, seen, notes)
}

fn finalize_inventory(
    root: &Path,
    seen: BTreeMap<(String, String, Option<String>), String>,
    mut notes: Vec<String>,
) -> DependencyInventory {
    // One pass over the deduplicated set: the same package pinned in two
    // lockfiles counts once, `total` and `by_ecosystem` cannot drift.
    let mut by_ecosystem: BTreeMap<String, usize> = BTreeMap::new();
    for (eco, _, _) in seen.keys() {
        *by_ecosystem.entry(eco.clone()).or_default() += 1;
    }
    let meta = load_meta(root, &mut notes);
    let mut dependencies: Vec<ExternalDependency> = seen
        .into_iter()
        .map(|((ecosystem, _, version), name)| {
            let stale = meta.as_ref().and_then(|meta| {
                let latest = meta.get(&(ecosystem.clone(), name.clone()))?;
                version.as_ref().map(|version| version != latest)
            });
            ExternalDependency {
                ecosystem,
                name,
                version,
                stale,
            }
        })
        .collect();
    if dependencies.is_empty() {
        notes.push(
            "no supported manifest or lockfile found (cargo, npm, pypi, composer, maven, nuget, golang)"
                .to_string(),
        );
    }
    let stale_count = meta.as_ref().map(|_| {
        dependencies
            .iter()
            .filter(|dependency| dependency.stale == Some(true))
            .count()
    });
    dependencies.sort_by(|a, b| {
        (&a.ecosystem, &a.name, a.version.as_deref()).cmp(&(
            &b.ecosystem,
            &b.name,
            b.version.as_deref(),
        ))
    });
    DependencyInventory {
        total: dependencies.len(),
        by_ecosystem,
        stale_count,
        dependencies,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, content).expect("write");
    }

    #[test]
    fn cargo_lock_pins_are_counted() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "Cargo.lock",
            r#"version = 3

[[package]]
name = "svelo-core"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.219"
"#,
        );
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 2);
        assert_eq!(inventory.by_ecosystem["cargo"], 2);
        assert_eq!(inventory.dependencies[0].name, "serde");
        assert_eq!(
            inventory.dependencies[0].version.as_deref(),
            Some("1.0.219")
        );
        assert_eq!(inventory.dependencies[1].name, "svelo-core");
        assert_eq!(inventory.stale_count, None, "no metadata imported");
    }

    #[test]
    fn npm_package_lock_v3_skips_the_root_package() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "apps/web/package-lock.json",
            r#"{"packages":{"":{"name":"own-app"},"node_modules/left-pad":{"version":"1.3.9"},"node_modules/@scope/pkg":{"version":"2.0.0"}}}"#,
        );
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 2);
        assert_eq!(inventory.by_ecosystem["npm"], 2);
        let names: Vec<&str> = inventory
            .dependencies
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, ["@scope/pkg", "left-pad"]);
    }

    #[test]
    fn npm_package_lock_v1_falls_back_to_dependencies() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "package-lock.json",
            r#"{"dependencies":{"express":{"version":"4.19.2"}}}"#,
        );
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.dependencies[0].name, "express");
        assert_eq!(inventory.dependencies[0].version.as_deref(), Some("4.19.2"));
    }

    #[test]
    fn pypi_spellings_of_one_package_count_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "a/requirements.txt", "zope.interface==6.0\n");
        write(dir.path(), "b/requirements.txt", "zope-interface==6.0\n");
        let inventory = dependency_inventory(dir.path());
        assert_eq!(
            inventory.dependencies.len(),
            1,
            "{:?}",
            inventory.dependencies
        );
        assert_eq!(inventory.dependencies[0].name, "zope.interface");
    }

    #[test]
    fn pypi_pins_have_versions_constraints_do_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "requirements.txt",
            "# comment\nrequests==2.32.3\nflask>=3.0\n-r other.txt\n",
        );
        write(
            dir.path(),
            "pyproject.toml",
            "[project]\ndependencies = [\"click>=8.1\"]\n",
        );
        let inventory = dependency_inventory(dir.path());
        let by_name: BTreeMap<&str, Option<&str>> = inventory
            .dependencies
            .iter()
            .map(|d| (d.name.as_str(), d.version.as_deref()))
            .collect();
        assert_eq!(by_name["requests"], Some("2.32.3"));
        assert_eq!(
            by_name["flask"], None,
            "a constraint is not a resolved version"
        );
        assert_eq!(by_name["click"], None);
        assert_eq!(inventory.by_ecosystem["pypi"], 3);
    }

    #[test]
    fn composer_skips_platform_requirements() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "composer.json",
            r#"{"require":{"php":">=8.2","ext-json":"*","monolog/monolog":"^3.0"}}"#,
        );
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.dependencies.len(), 1);
        assert_eq!(inventory.dependencies[0].name, "monolog/monolog");
    }

    #[test]
    fn maven_counts_coordinate_pairs_with_explicit_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "pom.xml",
            r#"<project><dependencies>
<dependency><groupId>org.slf4j</groupId><artifactId>slf4j-api</artifactId><version>2.0.13</version></dependency>
<dependency><groupId>a</groupId><artifactId>b</artifactId></dependency>
</dependencies></project>"#,
        );
        let inventory = dependency_inventory(dir.path());
        // Sorted by (ecosystem, name): the coordinate with the smaller
        // group id leads, and its missing <version> stays unknown.
        assert_eq!(inventory.dependencies[0].name, "a:b");
        assert_eq!(inventory.dependencies[0].version, None);
        assert_eq!(inventory.dependencies[1].name, "org.slf4j:slf4j-api");
        assert_eq!(inventory.dependencies[1].version.as_deref(), Some("2.0.13"));
    }

    #[test]
    fn pom_deps_finds_direct_dependencies() {
        let deps = pom_deps(
            r#"<project><dependencies>
<dependency><groupId>g</groupId><artifactId>a</artifactId><version>1.0</version></dependency>
</dependencies></project>"#,
        );
        assert_eq!(deps.len(), 1, "{deps:?}");
    }

    #[test]
    fn unknown_project_is_empty_with_a_coverage_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "Gemfile", "gem 'rails'");
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 0);
        assert!(
            inventory
                .notes
                .iter()
                .any(|note| note.contains("no supported manifest")),
            "{:?}",
            inventory.notes
        );
    }

    #[test]
    fn imported_meta_marks_stale_and_fresh_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "Cargo.lock",
            "[[package]]\nname = \"serde\"\nversion = \"1.0.100\"\n\n[[package]]\nname = \"toml\"\nversion = \"0.8.19\"\n",
        );
        write(
            dir.path(),
            ".svelo/dep-meta.json",
            r#"{"version":1,"packages":[{"ecosystem":"cargo","name":"serde","latest":"1.0.219"},{"ecosystem":"cargo","name":"toml","latest":"0.8.19"}]}"#,
        );
        let inventory = dependency_inventory(dir.path());
        let stale: Vec<(&str, Option<bool>)> = inventory
            .dependencies
            .iter()
            .map(|d| (d.name.as_str(), d.stale))
            .collect();
        assert_eq!(stale, [("serde", Some(true)), ("toml", Some(false))]);
        assert_eq!(inventory.stale_count, Some(1));
    }

    #[test]
    fn corrupt_meta_leaves_staleness_unknown_with_a_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "Cargo.lock",
            "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n",
        );
        write(dir.path(), ".svelo/dep-meta.json", "{ not json");
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 1);
        assert_eq!(inventory.stale_count, None);
        assert_eq!(inventory.dependencies[0].stale, None);
        assert!(
            inventory.notes.iter().any(|note| note.contains("corrupt")),
            "{:?}",
            inventory.notes
        );
    }

    #[test]
    fn same_package_in_two_lockfiles_counts_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n";
        write(dir.path(), "Cargo.lock", lock);
        write(dir.path(), "sub-crate/Cargo.lock", lock);
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 1);
        assert_eq!(inventory.by_ecosystem["cargo"], 1);
    }

    #[test]
    fn default_is_not_measured_not_clean() {
        let inventory = DependencyInventory::default();
        assert_eq!(inventory.total, 0);
        assert_eq!(inventory.stale_count, None, "staleness unknown, not zero");
    }

    #[test]
    fn test_fixtures_and_agent_worktrees_are_not_dependencies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry\"\n";
        write(dir.path(), "fixtures/demo/Cargo.lock", lock);
        write(dir.path(), ".claude/worktrees/a/Cargo.lock", lock);
        assert_eq!(dependency_inventory(dir.path()).total, 0);
    }

    #[test]
    fn a_byte_order_mark_does_not_break_a_lockfile() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "yarn.lock",
            "\u{FEFF}# yarn lockfile v1\n\nlodash@^4.17.21:\n  version \"4.17.21\"\n",
        );
        write(
            dir.path(),
            "web/package-lock.json",
            "\u{FEFF}{\"packages\":{\"node_modules/react\":{\"version\":\"18.3.1\"}}}",
        );
        let inventory = dependency_inventory(dir.path());
        let names: Vec<&str> = inventory
            .dependencies
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, ["lodash", "react"]);
    }

    #[test]
    fn deep_monorepo_lockfiles_are_found_without_a_bound() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry\"\n";
        write(
            dir.path(),
            &format!("{}/Cargo.lock", ["d"; 20].join("/")),
            lock,
        );
        let inventory = dependency_inventory(dir.path());
        assert_eq!(inventory.total, 1, "{:?}", inventory.notes);
        assert!(
            !inventory.notes.iter().any(|n| n.contains("deeper than")),
            "{:?}",
            inventory.notes
        );
    }

    #[test]
    fn go_testdata_and_maven_test_sources_are_not_dependencies() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(
            dir.path(),
            "pkg/loader/testdata/mods/broken/go.mod",
            "module broken\n\nrequire github.com/x/y v1.0.0\n",
        );
        let pom = r#"<project><dependencies>
<dependency><groupId>g</groupId><artifactId>fixture</artifactId><version>1.0</version></dependency>
</dependencies></project>"#;
        write(dir.path(), "src/test/resources/projects/case1/pom.xml", pom);
        assert_eq!(dependency_inventory(dir.path()).total, 0);
        // `src/main/resources` is production and stays searched.
        write(dir.path(), "src/main/resources/pom.xml", pom);
        assert_eq!(dependency_inventory(dir.path()).total, 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_manifests_and_meta_are_not_read() {
        let outside = tempfile::tempdir().expect("tempdir");
        write(outside.path(), "secret.txt", "TOPSECRET_TOKEN=abc\n");
        write(
            outside.path(),
            "meta.json",
            r#"{"version": 1, "packages": [{"ecosystem": "pypi", "name": "requests", "latest": "TOPSECRET"}]}"#,
        );
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "requirements.txt", "requests==2.31.0\n");
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("requirements-dev.txt"),
        )
        .expect("symlink");
        std::fs::create_dir_all(dir.path().join(".svelo")).expect("mkdir");
        std::os::unix::fs::symlink(
            outside.path().join("meta.json"),
            dir.path().join(META_REL_PATH),
        )
        .expect("symlink");
        let inventory = dependency_inventory(dir.path());
        let rendered = format!("{inventory:?}");
        assert!(!rendered.contains("TOPSECRET"), "{rendered}");
        // The regular manifest beside the link is still counted.
        assert_eq!(inventory.total, 1, "{rendered}");
        assert_eq!(inventory.dependencies[0].name, "requests");
        // A symlinked lockfile does not supersede the regular manifest either.
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("poetry.lock"),
        )
        .expect("symlink");
        assert_eq!(dependency_inventory(dir.path()).total, 1);
    }

    #[test]
    fn signature_is_stable() {
        let _: fn(&Path) -> DependencyInventory = dependency_inventory;
    }

    #[test]
    fn dependency_inventory_with_excludes_skips_excluded_dirs_and_manifests() {
        let _: fn(&Path) -> DependencyInventory = dependency_inventory;
        let _: fn(&Path, &[String]) -> DependencyInventory = dependency_inventory_with_excludes;
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = |name: &str, ver: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\nsource = \"registry\"\n")
        };
        write(dir.path(), "Cargo.lock", &lock("serde", "1.0.219"));
        write(
            dir.path(),
            "examples/demo/package-lock.json",
            r#"{"packages":{"":{"name":"demo"},"node_modules/demo-npm":{"version":"1.0.0"}}}"#,
        );
        write(
            dir.path(),
            "examples/demo/Cargo.lock",
            &lock("demo-cargo", "0.1.0"),
        );
        write(
            dir.path(),
            "my_examples_pkg/Cargo.lock",
            &lock("lookalike-cargo", "0.2.0"),
        );
        write(
            dir.path(),
            "extra/package-lock.json",
            r#"{"packages":{"":{"name":"extra"},"node_modules/ignored-npm":{"version":"1.0.0"}}}"#,
        );
        write(
            dir.path(),
            "extra/Cargo.lock",
            &lock("sibling-cargo", "0.3.0"),
        );

        assert_eq!(dependency_inventory(dir.path()).total, 6);

        let exclude = vec!["**/examples/**".into(), "extra/package-lock.json".into()];
        let inv = dependency_inventory_with_excludes(dir.path(), &exclude);
        let names: Vec<&str> = inv.dependencies.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["lookalike-cargo", "serde", "sibling-cargo"]);
        assert_eq!(inv.total, 3);
        assert!(!inv.by_ecosystem.contains_key("npm"));
        assert!(
            !inv.notes
                .iter()
                .any(|n| n.contains("examples/") || n.contains("extra/package-lock.json"))
        );

        let manifests: Vec<String> = manifest_deps_with_excludes(dir.path(), &exclude)
            .into_iter()
            .map(|(_, rel, _)| rel)
            .collect();
        assert_eq!(
            manifests,
            [
                "Cargo.lock",
                "extra/Cargo.lock",
                "my_examples_pkg/Cargo.lock"
            ]
        );
    }
}
