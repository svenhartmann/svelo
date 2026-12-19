//! Module identities for selected Go sources. No module downloads or execution.
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use svelo_extract::SourceFile;

/// Memoized `go.mod` reader: `None` means no `go.mod` at that directory,
/// `Some(None)` means an unreadable/invalid `go.mod` (stops inheritance),
/// `Some(Some(module))` holds the declared module path.
#[derive(Default)]
pub struct GoModCache {
    entries: HashMap<PathBuf, Option<Option<String>>>,
}

impl GoModCache {
    pub fn package_path(&mut self, root: &Path, relative: &str) -> String {
        let directory = Path::new(relative).parent().unwrap_or(Path::new(""));
        for ancestor in directory.ancestors() {
            let entry = self
                .entries
                .entry(ancestor.to_path_buf())
                .or_insert_with(|| {
                    let manifest = ancestor.join("go.mod");
                    svelo_flow_common::project_files::read_manifest(root, &manifest)
                        .ok()
                        .map(|source| svelo_extract::go::module_path(&source))
                });
            if let Some(parsed) = entry {
                if let Some(module) = parsed {
                    let suffix = directory
                        .strip_prefix(ancestor)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    return if suffix.is_empty() {
                        module.clone()
                    } else {
                        format!("{module}/{suffix}")
                    };
                }
                break; // An invalid nested module must not inherit its parent's identity.
            }
        }
        format!(
            "svelo.local/{}",
            directory.to_string_lossy().replace('\\', "/")
        )
    }
}

#[cfg(test)]
pub(crate) fn package_path(root: &Path, relative: &str) -> String {
    GoModCache::default().package_path(root, relative)
}

pub fn fingerprint(root: &Path, files: &[SourceFile]) -> [u8; 32] {
    let mut paths = std::collections::BTreeSet::new();
    for file in files.iter().filter(|f| f.lang == svelo_extract::Lang::Go) {
        for ancestor in Path::new(&file.rel_path)
            .parent()
            .unwrap_or(Path::new(""))
            .ancestors()
        {
            paths.insert(ancestor.join("go.mod"));
        }
    }
    let mut hash = Sha256::new();
    for path in paths {
        hash.update(path.to_string_lossy().as_bytes());
        hash.update([0]);
        match svelo_flow_common::project_files::read_manifest(root, &path) {
            Ok(source) => {
                hash.update([1]);
                hash.update(source.as_bytes());
            }
            Err(_) => hash.update([0]),
        }
        hash.update([0]);
    }
    hash.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_module_identity_and_manifest_changes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("nested/pkg")).unwrap();
        std::fs::write(d.path().join("go.mod"), "module example.org/root\n").unwrap();
        assert_eq!(
            package_path(d.path(), "nested/pkg/a.go"),
            "example.org/root/nested/pkg"
        );
        std::fs::write(d.path().join("nested/go.mod"), "module example.org/child\n").unwrap();
        assert_eq!(
            package_path(d.path(), "nested/pkg/a.go"),
            "example.org/child/pkg"
        );
        std::fs::write(d.path().join("nested/go.mod"), "invalid\n").unwrap();
        assert_eq!(
            package_path(d.path(), "nested/pkg/a.go"),
            "svelo.local/nested/pkg"
        );
    }
}
