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
