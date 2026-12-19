//! Helpers shared by the service topology scanners.
use std::path::Path;

use svelo_core::{ServiceDiagnostic, ServiceTopology, SveloError};

/// Canonical configuration location relative to the analyzed project root.
pub const DEFAULT_CONFIG_PATH: &str = ".svelo/svelo.toml";
/// Transitional legacy configuration locations read when `svelo.toml` is absent.
pub const LEGACY_CONFIG_PATH: &str = ".archguard/archguard.toml";
pub const LEGACY_ROOT_CONFIG_PATH: &str = "archguard.toml";

pub fn diagnostic(
    report: &mut ServiceTopology,
    file: &str,
    service: Option<&str>,
    message: impl Into<String>,
) {
    report.complete = false;
    report.diagnostics.push(ServiceDiagnostic {
        file: file.into(),
        service: service.map(str::to_owned),
        message: message.into(),
    });
}
pub fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
/// Test code: a test directory, a .NET test project (`Shop.Tests`, `Shop.UnitTests`),
/// a Gradle test source set (`integrationTest`, `testFixtures`), a pytest file
/// (`test_x.py`, `x_test.py`) or a `.test.`/`.spec.` file. The camel-case checks are
/// case-sensitive so `Contest`, `latest` and `Testimonials` stay production code.
pub fn test_path(rel: &str) -> bool {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    rel.split('/').any(|p| {
        let tail = p.rsplit('.').next().unwrap_or(p);
        let lower = p.to_ascii_lowercase();
        matches!(lower.as_str(), "test" | "tests" | "__tests__" | "__mocks__")
            || lower.ends_with(".tests")
            || lower.ends_with(".test")
            || p.ends_with("Tests")
            // Singular `Test` only for camelCase Gradle source sets (`integrationTest`)
            // and dotted projects (`Shop.Test`), so a feature folder like `ABTest/` stays code.
            || (tail.ends_with("Test") && (p.contains('.') || tail.starts_with(|c: char| c.is_ascii_lowercase())))
            || [p, tail].iter().any(|s| {
                s.strip_prefix("test")
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
            })
    }) || file.starts_with("test_")
        || file.ends_with("_test.py")
        || rel.contains(".test.")
        || rel.contains(".spec.")
}
/// The services whose source scope (build context or project path) is the
/// deepest one containing `rel`; several when their scopes tie.
pub fn owners(topology: &ServiceTopology, rel: &str) -> Vec<String> {
    let mut projects = std::collections::HashMap::with_capacity(topology.projects.len());
    for p in &topology.projects {
        projects.entry(p.id.as_str()).or_insert(p.path.as_str());
    }
    let mut best: Option<(usize, std::collections::BTreeSet<&str>)> = None;
    for s in &topology.services {
        let project = s
            .project
            .as_deref()
            .and_then(|id| projects.get(id).copied());
        for dir in s.build_context.as_deref().into_iter().chain(project) {
            let dir = dir.trim_end_matches('/');
            let depth = if dir == "." || dir.is_empty() {
                0
            } else if rel.starts_with(dir) && rel.as_bytes().get(dir.len()) == Some(&b'/') {
                dir.split('/').count()
            } else {
                continue;
            };
            match &mut best {
                Some((d, ids)) if *d == depth => {
                    ids.insert(&s.id);
                }
                Some((d, _)) if *d > depth => {}
                _ => best = Some((depth, std::collections::BTreeSet::from([s.id.as_str()]))),
            }
        }
    }
    best.map_or(vec![], |(_, ids)| {
        ids.into_iter().map(str::to_owned).collect()
    })
}
pub fn excluded(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | ".svelo"
            | ".archguard"
            | ".claude"
            | ".codex"
            | "examples"
            | "fixtures"
            | ".idea"
            | ".gradle"
            | "target"
            | "node_modules"
            | "vendor"
            | "dist"
            | "build"
            | ".venv"
            | "venv"
            | "__pycache__"
    )
}
/// Shared discovery bounds for manifests and deployment declarations.
/// Samples remain analyzable when explicitly selected as the analysis root.
pub struct Discovery {
    excludes: svelo_core::Excludes,
}
impl Discovery {
    pub fn new(root: &Path, report: &mut ServiceTopology) -> Result<Self, SveloError> {
        // Only explicit discovery exclusions apply here. Import defaults (e.g.
        // tests/**), source roots and semantic settings do not constrain inventory.
        let mut patterns = Vec::new();
        for name in [
            DEFAULT_CONFIG_PATH,
            "svelo.toml",
            LEGACY_CONFIG_PATH,
            LEGACY_ROOT_CONFIG_PATH,
        ] {
            // No-follow read: a symlinked config is refused (as in config.rs), so
            // a parse error can never quote a file outside the root.
            if std::fs::symlink_metadata(root.join(name)).is_err() {
                continue;
            }
            match crate::repo_file::read_repo_file(root, Path::new(name), 1024 * 1024)
                .map_err(|error| error.to_string())
                .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
                .and_then(|text| {
                    text.parse::<toml::Table>()
                        .map_err(|error| error.to_string())
                }) {
                Ok(table) => {
                    if let Some(excludes) = table.get("project").and_then(|p| p.get("exclude")) {
                        let entries = excludes.as_array().ok_or_else(|| {
                            SveloError::Config("project.exclude must be an array".into())
                        })?;
                        for entry in entries {
                            patterns.push(
                                entry
                                    .as_str()
                                    .ok_or_else(|| {
                                        SveloError::Config(
                                            "project.exclude entries must be strings".into(),
                                        )
                                    })?
                                    .to_owned(),
                            );
                        }
                    }
                }
                Err(error) => diagnostic(
                    report,
                    name,
                    None,
                    format!(
                        "Discovery exclusions could not be read; continuing independent service analysis: {error}"
                    ),
                ),
            }
            break;
        }
        Ok(Self {
            excludes: svelo_core::Excludes::new(&patterns)?,
        })
    }
    /// Walk `root` once per active [`crate::walk_session`] and reuse the
    /// entries across readers; falls through directly when no session is active.
    pub fn walk_cached(&self, root: &Path) -> crate::walk_session::CachedWalk {
        if let Some(cached) = crate::walk_session::get_walk(root) {
            return cached;
        }
        let mut entries = Vec::new();
        let mut errors = Vec::new();
        for entry in self.walk(root) {
            match entry {
                Ok(e) => {
                    let is_file = e.file_type().is_some_and(|t| t.is_file());
                    let path = e.into_path();
                    let rel = relative(root, &path);
                    entries.push(crate::walk_session::WalkEntry { path, rel, is_file });
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        let result = crate::walk_session::CachedWalk {
            entries: std::sync::Arc::new(entries),
            errors: std::sync::Arc::new(errors),
        };
        crate::walk_session::put_walk(root, result.clone());
        result
    }

    pub fn walk(&self, root: &Path) -> ignore::Walk {
        let root = root.to_path_buf();
        let scope_root = root.clone();
        let excludes = self.excludes.clone();
        ignore::WalkBuilder::new(root)
            .hidden(false)
            .follow_links(false)
            .require_git(false)
            .git_global(false)
            .max_depth(Some(64))
            .sort_by_file_name(std::cmp::Ord::cmp)
            .filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let name = entry.file_name().to_string_lossy();
                let path = relative(&scope_root, entry.path());
                !excluded(&name)
                    && !matches!(name.as_ref(), "bin" | "obj")
                    && !excludes
                        .is_match(&path, entry.file_type().is_some_and(|kind| kind.is_dir()))
            })
            .build()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(unix)]
    /// A configuration that is a symlink is not read, and nothing of the
    /// file it points to reaches a diagnostic (it may lie outside the root).
    #[test]
    fn a_symlinked_configuration_is_not_read_and_its_content_not_quoted() {
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("root"), dir.path().join("outside"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("leak.toml"), "LEAKMARK = = broken\n").unwrap();
        std::os::unix::fs::symlink(outside.join("leak.toml"), root.join("svelo.toml")).unwrap();
        let mut report = ServiceTopology::default();
        Discovery::new(&root, &mut report).unwrap();
        let text = format!("{:?}", report.diagnostics);
        assert!(!text.contains("LEAKMARK"), "{text}");
        assert!(!text.contains("broken"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_analysis_root_still_reads_its_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        std::fs::write(real.join("svelo.toml"), "[project]\nexclude = []\n").expect("write");
        std::os::unix::fs::symlink(&real, dir.path().join("link")).expect("symlink");
        let mut report = ServiceTopology::default();
        Discovery::new(&dir.path().join("link"), &mut report).expect("discovery");
        assert!(report.diagnostics.is_empty(), "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_discovery_config_is_not_read_or_quoted() {
        let outside = tempfile::tempdir().expect("tempdir");
        let secret = outside.path().join("secret");
        std::fs::write(&secret, "TOPSECRET_TOKEN = = abc\n").expect("write");
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(root.path().join(".svelo")).expect("mkdir");
        std::os::unix::fs::symlink(&secret, root.path().join(".svelo/svelo.toml"))
            .expect("symlink");
        let mut report = ServiceTopology::default();
        Discovery::new(root.path(), &mut report).expect("discovery");
        let rendered = format!("{report:?}");
        assert!(!rendered.contains("TOPSECRET"), "{rendered}");
        assert_eq!(report.diagnostics.len(), 1, "{rendered}");

        // A regular config still applies its exclusions.
        std::fs::remove_file(root.path().join(".svelo/svelo.toml")).expect("rm");
        std::fs::write(
            root.path().join("svelo.toml"),
            "[project]\nexclude = [\"skipped/**\"]\n",
        )
        .expect("write");
        let mut report = ServiceTopology::default();
        let discovery = Discovery::new(root.path(), &mut report).expect("discovery");
        assert!(report.diagnostics.is_empty(), "{report:?}");
        std::fs::create_dir(root.path().join("skipped")).expect("mkdir");
        std::fs::write(root.path().join("skipped/x.txt"), "").expect("write");
        let walked: Vec<_> = discovery
            .walk(root.path())
            .flatten()
            .map(|e| relative(root.path(), e.path()))
            .collect();
        assert!(
            !walked.iter().any(|p| p.starts_with("skipped")),
            "{walked:?}"
        );
    }
}
