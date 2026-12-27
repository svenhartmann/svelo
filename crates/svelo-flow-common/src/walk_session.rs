//! Thread-local scoped walk and file-read cache shared across multi-reader
//! orchestrations (`services`, `search`, `ui_flow`, `domain_model`).
//!
//! Outside an active session, every call falls through directly to the
//! filesystem so standalone unit tests and callers see unchanged behavior.
//! Inside an active session, the guard clears all cached state on drop.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Upper bound on total cached file bytes per session (64 MiB).
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Individual files larger than 1 MiB bypass the in-memory content cache.
const MAX_CACHED_FILE: usize = 1024 * 1024;

/// One filesystem entry from a [`crate::support::Discovery`] walk.
#[derive(Debug, Clone)]
pub struct WalkEntry {
    pub path: PathBuf,
    pub rel: String,
    pub is_file: bool,
}

/// Cached output of one [`crate::support::Discovery`] walk.
#[derive(Debug, Clone)]
pub struct CachedWalk {
    pub entries: Arc<Vec<WalkEntry>>,
    pub errors: Arc<Vec<String>>,
}

/// Cached output of [`crate::extract_ctx::walk`]: `(files, errors, notes)`.
pub(crate) type CachedExtractWalk = (
    Arc<Vec<String>>,
    Arc<Vec<String>>,
    Arc<Vec<(String, String)>>,
);

/// Cached output of a domain walk: `(files, errors)`.
pub(crate) type CachedDomainWalk = (Arc<Vec<String>>, Arc<Vec<String>>);

#[derive(Default)]
struct SessionState {
    walks: HashMap<PathBuf, CachedWalk>,
    extract_walks: HashMap<PathBuf, CachedExtractWalk>,
    domain_walks: HashMap<(PathBuf, usize), CachedDomainWalk>,
    files: HashMap<(PathBuf, PathBuf), Arc<[u8]>>,
    cached_bytes: usize,
}

thread_local! {
    static SESSION: RefCell<Option<SessionState>> = const { RefCell::new(None) };
}

/// RAII guard for a scoped walk/read session. Nested calls are no-ops; the
/// outermost guard clears the cache on drop.
pub struct WalkSessionGuard {
    owner: bool,
}

impl Drop for WalkSessionGuard {
    fn drop(&mut self) {
        if self.owner {
            SESSION.with(|slot| {
                *slot.borrow_mut() = None;
            });
        }
    }
}

/// Start a thread-local walk and file-read cache for the current orchestration.
pub fn enter() -> WalkSessionGuard {
    let owner = SESSION.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(SessionState::default());
            true
        } else {
            false
        }
    });
    WalkSessionGuard { owner }
}

pub(crate) fn get_walk(root: &Path) -> Option<CachedWalk> {
    SESSION.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|state| state.walks.get(root).cloned())
    })
}

pub(crate) fn put_walk(root: &Path, walk: CachedWalk) {
    SESSION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.walks.insert(root.to_path_buf(), walk);
        }
    });
}

pub(crate) fn get_extract_walk(root: &Path) -> Option<CachedExtractWalk> {
    SESSION.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|state| state.extract_walks.get(root).cloned())
    })
}

pub(crate) fn put_extract_walk(root: &Path, walk: CachedExtractWalk) {
    SESSION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.extract_walks.insert(root.to_path_buf(), walk);
        }
    });
}

pub(crate) fn get_domain_walk(root: &Path, skip_id: usize) -> Option<CachedDomainWalk> {
    SESSION.with(|slot| {
        slot.borrow().as_ref().and_then(|state| {
            state
                .domain_walks
                .get(&(root.to_path_buf(), skip_id))
                .cloned()
        })
    })
}

pub(crate) fn put_domain_walk(root: &Path, skip_id: usize, walk: CachedDomainWalk) {
    SESSION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state
                .domain_walks
                .insert((root.to_path_buf(), skip_id), walk);
        }
    });
}

pub(crate) fn get_file(root: &Path, relative: &Path) -> Option<Arc<[u8]>> {
    SESSION.with(|slot| {
        slot.borrow().as_ref().and_then(|state| {
            state
                .files
                .get(&(root.to_path_buf(), relative.to_path_buf()))
                .cloned()
        })
    })
}

pub(crate) fn put_file(root: &Path, relative: &Path, bytes: &[u8]) {
    if bytes.len() > MAX_CACHED_FILE {
        return;
    }
    SESSION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut()
            && state.cached_bytes.saturating_add(bytes.len()) <= MAX_CACHE_BYTES
        {
            let key = (root.to_path_buf(), relative.to_path_buf());
            if !state.files.contains_key(&key) {
                state.cached_bytes += bytes.len();
                state.files.insert(key, Arc::from(bytes));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_test_support::test_clock::fastest_pair;

    fn sample_walk(rel: &str) -> CachedWalk {
        CachedWalk {
            entries: Arc::new(vec![WalkEntry {
                path: PathBuf::from(rel),
                rel: rel.to_string(),
                is_file: true,
            }]),
            errors: Arc::new(Vec::new()),
        }
    }

    #[test]
    fn outside_session_all_caches_pass_through_as_none() {
        let root = Path::new("/tmp/no-session");
        put_walk(root, sample_walk("a.rs"));
        put_extract_walk(
            root,
            (
                Arc::new(vec!["a.rs".into()]),
                Arc::new(Vec::new()),
                Arc::new(Vec::new()),
            ),
        );
        put_domain_walk(
            root,
            7,
            (Arc::new(vec!["d.rs".into()]), Arc::new(Vec::new())),
        );
        put_file(root, Path::new("a.rs"), b"hello");

        assert!(get_walk(root).is_none());
        assert!(get_extract_walk(root).is_none());
        assert!(get_domain_walk(root, 7).is_none());
        assert!(get_file(root, Path::new("a.rs")).is_none());
    }

    #[test]
    fn nested_guards_keep_cache_until_outermost_drops() {
        let root = Path::new("/tmp/nested-session");
        let outer = enter();
        put_walk(root, sample_walk("a.rs"));
        put_file(root, Path::new("a.rs"), b"outer");

        let inner = enter();
        assert_eq!(
            get_file(root, Path::new("a.rs")).as_deref(),
            Some(b"outer".as_slice())
        );
        put_file(root, Path::new("b.rs"), b"inner");
        drop(inner);

        assert!(get_walk(root).is_some());
        assert_eq!(
            get_file(root, Path::new("b.rs")).as_deref(),
            Some(b"inner".as_slice())
        );

        drop(outer);
        assert!(get_walk(root).is_none());
        assert!(get_file(root, Path::new("a.rs")).is_none());

        let fresh = enter();
        assert!(get_file(root, Path::new("a.rs")).is_none());
        drop(fresh);
    }

    #[test]
    fn caches_distinct_keys_and_isolates_threads() {
        let _guard = enter();
        let (root_a, root_b) = (Path::new("/tmp/root-a"), Path::new("/tmp/root-b"));
        put_walk(root_a, sample_walk("a.rs"));
        put_walk(root_b, sample_walk("b.rs"));
        put_extract_walk(
            root_a,
            (
                Arc::new(vec!["ea.rs".into()]),
                Arc::new(vec![]),
                Arc::new(vec![]),
            ),
        );
        put_domain_walk(
            root_a,
            1,
            (Arc::new(vec!["d1.rs".into()]), Arc::new(vec![])),
        );
        put_domain_walk(
            root_a,
            2,
            (Arc::new(vec!["d2.rs".into()]), Arc::new(vec![])),
        );
        put_file(root_a, Path::new("f.txt"), b"A");
        put_file(root_b, Path::new("f.txt"), b"B");

        assert_eq!(get_walk(root_a).unwrap().entries[0].rel, "a.rs");
        assert_eq!(get_walk(root_b).unwrap().entries[0].rel, "b.rs");
        assert_eq!(get_extract_walk(root_a).unwrap().0[0], "ea.rs");
        assert!(get_extract_walk(root_b).is_none());
        assert_eq!(get_domain_walk(root_a, 1).unwrap().0[0], "d1.rs");
        assert_eq!(get_domain_walk(root_a, 2).unwrap().0[0], "d2.rs");
        assert!(get_domain_walk(root_b, 1).is_none());
        assert_eq!(
            get_file(root_a, Path::new("f.txt")).as_deref(),
            Some(b"A".as_slice())
        );
        assert_eq!(
            get_file(root_b, Path::new("f.txt")).as_deref(),
            Some(b"B".as_slice())
        );

        let handle = std::thread::spawn(|| {
            assert!(get_file(Path::new("/tmp/root-a"), Path::new("f.txt")).is_none());
            let _child = enter();
            put_file(Path::new("/tmp/root-a"), Path::new("child.txt"), b"C");
            assert!(get_file(Path::new("/tmp/root-a"), Path::new("child.txt")).is_some());
        });
        handle.join().expect("thread");
        assert!(get_file(root_a, Path::new("child.txt")).is_none());
    }

    #[test]
    fn enforces_per_file_and_total_byte_cache_budgets() {
        let _guard = enter();
        let root = Path::new("/tmp/budget");

        // Oversized single file (> 1 MiB) bypasses cache.
        let oversized = vec![b'x'; MAX_CACHED_FILE + 1];
        put_file(root, Path::new("too_big.bin"), &oversized);
        assert!(get_file(root, Path::new("too_big.bin")).is_none());

        // Fill 63 * 1 MiB + (1 MiB - 10 bytes) = MAX_CACHE_BYTES - 10.
        let one_mib = vec![b'a'; MAX_CACHED_FILE];
        for idx in 0..63 {
            put_file(root, Path::new(&format!("f{idx}.bin")), &one_mib);
        }
        // Re-inserting an existing key keeps original bytes and does not consume budget.
        put_file(root, Path::new("f0.bin"), b"ignored");
        assert_eq!(
            get_file(root, Path::new("f0.bin")).unwrap().len(),
            MAX_CACHED_FILE
        );

        let nearly_full = vec![b'b'; MAX_CACHED_FILE - 10];
        put_file(root, Path::new("f63.bin"), &nearly_full);
        assert!(get_file(root, Path::new("f63.bin")).is_some());

        // 11 bytes exceeds remaining 10-byte budget; 10 bytes fits; next 1 byte is rejected.
        put_file(root, Path::new("over11.bin"), &[b'c'; 11]);
        assert!(get_file(root, Path::new("over11.bin")).is_none());
        put_file(root, Path::new("fit10.bin"), &[b'd'; 10]);
        assert_eq!(get_file(root, Path::new("fit10.bin")).unwrap().len(), 10);
        put_file(root, Path::new("over1.bin"), b"z");
        assert!(get_file(root, Path::new("over1.bin")).is_none());
    }

    fn cached_walk_for(root: &Path, skip_dir: &str) -> CachedWalk {
        if let Some(cached) = get_walk(root) {
            return cached;
        }
        let skip = skip_dir.to_string();
        let mut entries = Vec::new();
        let mut errors = Vec::new();
        let walker = ignore::WalkBuilder::new(root)
            .hidden(false)
            .follow_links(false)
            .require_git(false)
            .git_global(false)
            .sort_by_file_name(std::cmp::Ord::cmp)
            .filter_entry(move |e| {
                let name = e.file_name().to_str();
                e.depth() == 0
                    || (!matches!(name, Some(".git" | "target")) && name != Some(skip.as_str()))
            })
            .build();
        for item in walker {
            match item {
                Ok(e) => {
                    let is_file = e.file_type().is_some_and(|t| t.is_file());
                    let path = e.into_path();
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    entries.push(WalkEntry { path, rel, is_file });
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        let result = CachedWalk {
            entries: Arc::new(entries),
            errors: Arc::new(errors),
        };
        put_walk(root, result.clone());
        result
    }

    #[test]
    fn walk_cache_iterates_excludes_and_reuses_session_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        for sub in ["src", ".git", "target/debug", "generated"] {
            std::fs::create_dir_all(root.join(sub)).expect("mkdir");
        }
        std::fs::write(root.join("src/a.rs"), "fn a() {}\n").expect("write");
        std::fs::write(root.join("src/b.rs"), "fn b() {}\n").expect("write");
        std::fs::write(root.join(".git/config"), "[core]\n").expect("write");
        std::fs::write(root.join("target/debug/out"), "bin\n").expect("write");
        std::fs::write(root.join("generated/gen.rs"), "fn g() {}\n").expect("write");

        let session = enter();
        let first = cached_walk_for(root, "generated");
        let files: Vec<&str> = first
            .entries
            .iter()
            .filter(|e| e.is_file)
            .map(|e| e.rel.as_str())
            .collect();
        assert_eq!(files, vec!["src/a.rs", "src/b.rs"]);

        // New file on disk is invisible until the session ends.
        std::fs::write(root.join("src/c.rs"), "fn c() {}\n").expect("write");
        let second = cached_walk_for(root, "generated");
        assert!(Arc::ptr_eq(&first.entries, &second.entries));

        drop(session);
        let refreshed = cached_walk_for(root, "generated");
        let after: Vec<&str> = refreshed
            .entries
            .iter()
            .filter(|e| e.is_file)
            .map(|e| e.rel.as_str())
            .collect();
        assert_eq!(after, vec!["src/a.rs", "src/b.rs", "src/c.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn walk_cache_does_not_follow_escaping_or_cyclic_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::create_dir_all(outside.join("deep")).expect("mkdir");
        std::fs::write(root.join("keep.txt"), "ok").expect("write");
        std::fs::write(outside.join("secret.txt"), "SECRET").expect("write");
        std::fs::write(outside.join("deep/nested.txt"), "SECRET").expect("write");

        symlink(outside.join("secret.txt"), root.join("escape_file.txt")).expect("symlink");
        symlink(&outside, root.join("escape_dir")).expect("symlink");
        symlink(&root, root.join("cycle_dir")).expect("symlink");

        let _session = enter();
        let walked = cached_walk_for(&root, "generated");
        let files: Vec<&str> = walked
            .entries
            .iter()
            .filter(|e| e.is_file)
            .map(|e| e.rel.as_str())
            .collect();
        assert_eq!(files, vec!["keep.txt"]);
        assert!(
            !walked
                .entries
                .iter()
                .any(|e| e.rel.contains("secret") || e.rel.contains("nested")),
            "{:?}",
            walked.entries
        );
    }

    #[test]
    fn cache_insert_and_lookup_scale_linearly() {
        let root = Path::new("/tmp/scale");
        let keys_small: Vec<PathBuf> = (0..500)
            .map(|i| PathBuf::from(format!("f{i}.rs")))
            .collect();
        let keys_large: Vec<PathBuf> = (0..2_000)
            .map(|i| PathBuf::from(format!("f{i}.rs")))
            .collect();

        let (t_small, t_large) = fastest_pair(
            3,
            || {
                let _g = enter();
                for k in &keys_small {
                    put_file(root, k, b"payload");
                    std::hint::black_box(get_file(root, k));
                }
            },
            || {
                let _g = enter();
                for k in &keys_large {
                    put_file(root, k, b"payload");
                    std::hint::black_box(get_file(root, k));
                }
            },
        );
        let ratio = t_large / t_small;
        assert!(
            ratio < 8.0,
            "expected linear cache scaling, got ratio {ratio:.2}"
        );
    }
}
