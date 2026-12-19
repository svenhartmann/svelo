//! Bounded in-memory cache for repeated / paginated MCP `Run::at` calls,
//! validated via cheap `(mtime, len)` metadata stamps without reading sources.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use svelo_engine::LoadedConfig;
use svelo_engine::core::domain_model::DomainModel;
use svelo_engine::core::{ServiceTopology, SveloError, UiFlow};

const MAX_CACHED_RUNS: usize = 8;

const ROOT_MANIFESTS: &[&str] = &[
    "svelo.toml",
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "composer.lock",
    "poetry.lock",
    "go.sum",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "tsconfig.json",
];

type CacheMap<T> = HashMap<(PathBuf, u8), (String, Arc<T>)>;

pub(crate) struct RunCache<T> {
    entries: Mutex<CacheMap<T>>,
}

impl<T> RunCache<T> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn get(&self, root: &Path, level_tag: u8, stamp: &str) -> Option<Arc<T>> {
        let guard = self.entries.lock().ok()?;
        let (cached_stamp, cached) = guard.get(&(root.to_path_buf(), level_tag))?;
        (cached_stamp == stamp).then(|| Arc::clone(cached))
    }

    pub(crate) fn put(&self, root: PathBuf, level_tag: u8, stamp: String, value: Arc<T>) {
        if let Ok(mut guard) = self.entries.lock() {
            let key = (root, level_tag);
            if guard.len() >= MAX_CACHED_RUNS && !guard.contains_key(&key) {
                guard.clear();
            }
            guard.insert(key, (stamp, value));
        }
    }
}

/// Cheap metadata-only stamp covering configured sources, effective config,
/// `.svelo/` evidence files and root manifests (no full source reads).
pub(crate) fn stamp(root: &Path, loaded: &LoadedConfig) -> Option<String> {
    let source = svelo_engine::source_stamp(root, &loaded.config).ok()?;
    let cfg = serde_json::to_string(&loaded.config).ok()?;
    let mut out = String::with_capacity(source.len() + cfg.len() + 256);
    let _ = write!(out, "{source}|{cfg}|");
    let mut extras = collect_extra_stamps(root);
    extras.sort();
    for (name, secs, nanos, len) in extras {
        let _ = write!(out, "{name}:{secs}.{nanos}:{len};");
    }
    Some(out)
}

fn collect_extra_stamps(root: &Path) -> Vec<(String, u64, u32, u64)> {
    let mut extras = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join(".svelo")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "cache.json" || name.ends_with(".tmp") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                let (secs, nanos) = mtime_parts(&meta);
                extras.push((format!(".svelo/{name}"), secs, nanos, meta.len()));
            }
        }
    }
    for name in ROOT_MANIFESTS {
        if let Ok(meta) = std::fs::metadata(root.join(name)) {
            let (secs, nanos) = mtime_parts(&meta);
            extras.push(((*name).to_string(), secs, nanos, meta.len()));
        }
    }
    extras
}

fn mtime_parts(meta: &std::fs::Metadata) -> (u64, u32) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0))
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    ".terraform",
    "dist",
    "build",
    "bin",
    "obj",
];

fn stamp_dir_metadata(root: &Path, out: &mut Vec<(String, u64, u32, u64)>) {
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visit_stamp_entry(&entry, &prefix, &mut stack, out);
        }
    }
}

fn visit_stamp_entry(
    entry: &std::fs::DirEntry,
    prefix: &str,
    stack: &mut Vec<(PathBuf, String)>,
    out: &mut Vec<(String, u64, u32, u64)>,
) {
    let Ok(ft) = entry.file_type() else { return };
    let name = entry.file_name().to_string_lossy().into_owned();
    let rel = if prefix.is_empty() {
        name.clone()
    } else {
        format!("{prefix}/{name}")
    };
    if ft.is_dir() {
        if !SKIP_DIRS.contains(&name.as_str()) {
            stack.push((entry.path(), rel));
        }
        return;
    }
    if !ft.is_file() || (prefix == ".svelo" && (name == "cache.json" || name.ends_with(".tmp"))) {
        return;
    }
    if let Ok(meta) = entry.metadata() {
        let (secs, nanos) = mtime_parts(&meta);
        out.push((rel, secs, nanos, meta.len()));
    }
}

fn tree_stamp(roots: &[&Path], extra: &str) -> String {
    let mut entries = Vec::new();
    for root in roots {
        stamp_dir_metadata(root, &mut entries);
    }
    entries.sort();
    let mut hasher = DefaultHasher::new();
    extra.hash(&mut hasher);
    entries.hash(&mut hasher);
    format!("{:016x}:{}", hasher.finish(), entries.len())
}

pub(crate) fn cached_services(root: &Path) -> Result<Arc<ServiceTopology>, SveloError> {
    static CACHE: OnceLock<RunCache<ServiceTopology>> = OnceLock::new();
    let cache = CACHE.get_or_init(RunCache::new);
    let stamp = tree_stamp(&[root], "services");
    if let Some(hit) = cache.get(root, 0, &stamp) {
        return Ok(hit);
    }
    let fresh = Arc::new(svelo_engine::analyze_services(root)?);
    cache.put(root.to_path_buf(), 0, stamp, Arc::clone(&fresh));
    Ok(fresh)
}

pub(crate) fn cached_ui_flow(
    root: &Path,
    server_root: &Path,
    loaded: &LoadedConfig,
) -> Result<Arc<UiFlow>, SveloError> {
    static CACHE: OnceLock<RunCache<UiFlow>> = OnceLock::new();
    let cache = CACHE.get_or_init(RunCache::new);
    let backend_paths: Vec<PathBuf> = loaded
        .config
        .views
        .backends
        .iter()
        .map(|b| root.join(b))
        .collect();
    let mut roots: Vec<&Path> = vec![root];
    roots.extend(backend_paths.iter().map(PathBuf::as_path));
    let extra = format!(
        "ui_flow|{}|{}",
        server_root.display(),
        serde_json::to_string(&loaded.config).unwrap_or_default()
    );
    let stamp = tree_stamp(&roots, &extra);
    if let Some(hit) = cache.get(root, 0, &stamp) {
        return Ok(hit);
    }
    let ctx = svelo_engine::extract_ctx::ExtractContext::new(root, &loaded.config)
        .confined_to(server_root);
    let fresh = Arc::new(svelo_engine::ui_flow::analyze_with(&ctx)?);
    cache.put(root.to_path_buf(), 0, stamp, Arc::clone(&fresh));
    Ok(fresh)
}

pub(crate) fn cached_domain_model(
    root: &Path,
    server_root: &Path,
    loaded: &LoadedConfig,
) -> Result<Arc<DomainModel>, SveloError> {
    static CACHE: OnceLock<RunCache<DomainModel>> = OnceLock::new();
    let cache = CACHE.get_or_init(RunCache::new);
    let extra = format!(
        "domain_model|{}|{}",
        server_root.display(),
        serde_json::to_string(&loaded.config).unwrap_or_default()
    );
    let stamp = tree_stamp(&[root], &extra);
    if let Some(hit) = cache.get(root, 0, &stamp) {
        return Ok(hit);
    }
    let ctx = svelo_engine::extract_ctx::ExtractContext::new(root, &loaded.config)
        .confined_to(server_root);
    let fresh = Arc::new(svelo_engine::domain_model::analyze_with(&ctx)?);
    cache.put(root.to_path_buf(), 0, stamp, Arc::clone(&fresh));
    Ok(fresh)
}
