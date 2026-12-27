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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn run_cache_hit_miss_level_isolation_and_stamp_invalidation() {
        let cache = RunCache::<String>::new();
        let root_a = PathBuf::from("/workspace/a");
        let root_b = PathBuf::from("/workspace/b");

        assert!(cache.get(&root_a, 0, "s1").is_none());

        let v1 = Arc::new("first".to_string());
        cache.put(root_a.clone(), 0, "s1".into(), Arc::clone(&v1));

        let hit = cache.get(&root_a, 0, "s1").expect("expected cache hit");
        assert!(Arc::ptr_eq(&hit, &v1));
        assert!(cache.get(&root_a, 1, "s1").is_none());
        assert!(cache.get(&root_b, 0, "s1").is_none());
        assert!(cache.get(&root_a, 0, "s2").is_none());

        let v2 = Arc::new("second".to_string());
        cache.put(root_a.clone(), 0, "s2".into(), Arc::clone(&v2));
        assert!(cache.get(&root_a, 0, "s1").is_none());
        assert!(Arc::ptr_eq(&cache.get(&root_a, 0, "s2").unwrap(), &v2));
    }

    #[test]
    fn run_cache_enforces_capacity_bound_without_evicting_on_update() {
        let cache = RunCache::<usize>::new();
        for i in 0..MAX_CACHED_RUNS {
            cache.put(
                PathBuf::from(format!("/repo/{i}")),
                0,
                format!("s{i}"),
                Arc::new(i),
            );
        }
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_CACHED_RUNS);
        for i in 0..MAX_CACHED_RUNS {
            assert_eq!(
                *cache
                    .get(Path::new(&format!("/repo/{i}")), 0, &format!("s{i}"))
                    .unwrap(),
                i
            );
        }

        // Updating an existing key at capacity must not evict sibling entries.
        cache.put(PathBuf::from("/repo/0"), 0, "s0-new".into(), Arc::new(100));
        assert_eq!(cache.entries.lock().unwrap().len(), MAX_CACHED_RUNS);
        assert_eq!(*cache.get(Path::new("/repo/0"), 0, "s0-new").unwrap(), 100);
        assert_eq!(*cache.get(Path::new("/repo/7"), 0, "s7").unwrap(), 7);

        // Inserting a distinct entry beyond MAX_CACHED_RUNS resets the map and keeps the new entry.
        cache.put(
            PathBuf::from("/repo/overflow"),
            0,
            "s-over".into(),
            Arc::new(999),
        );
        assert_eq!(cache.entries.lock().unwrap().len(), 1);
        assert!(cache.get(Path::new("/repo/7"), 0, "s7").is_none());
        assert_eq!(
            *cache.get(Path::new("/repo/overflow"), 0, "s-over").unwrap(),
            999
        );
    }

    #[test]
    fn run_cache_handles_poisoned_mutex_without_panicking() {
        let cache = Arc::new(RunCache::<usize>::new());
        cache.put(PathBuf::from("/repo/a"), 0, "s1".into(), Arc::new(42));

        let poison_target = Arc::clone(&cache);
        let handle = std::thread::spawn(move || {
            let _guard = poison_target.entries.lock().unwrap();
            panic!("intentional mutex poison");
        });
        assert!(handle.join().is_err());

        assert!(cache.get(Path::new("/repo/a"), 0, "s1").is_none());
        cache.put(PathBuf::from("/repo/b"), 0, "s2".into(), Arc::new(7));
        assert!(cache.get(Path::new("/repo/b"), 0, "s2").is_none());
    }

    #[test]
    fn stamp_and_tree_stamp_invalidate_on_changes_and_ignore_skipped_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".svelo")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn a() {}\n").unwrap();

        let loaded = svelo_engine::load_config(None, root).unwrap();
        let s0 = stamp(root, &loaded).expect("stamp should succeed");
        assert_eq!(stamp(root, &loaded).as_deref(), Some(s0.as_str()));
        let t0 = tree_stamp(&[root], "services");
        assert_eq!(tree_stamp(&[root], "services"), t0);

        // Ignored artifacts and SKIP_DIRS must not invalidate stamps.
        fs::write(root.join(".svelo/cache.json"), "{\"cached\":true}").unwrap();
        fs::write(root.join(".svelo/write.tmp"), "temp").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(root.join("target/debug/bin"), "binary").unwrap();
        assert_eq!(stamp(root, &loaded).as_deref(), Some(s0.as_str()));
        assert_eq!(tree_stamp(&[root], "services"), t0);

        // Changing source length, .svelo evidence, root manifest, config, or extra invalidates.
        fs::write(root.join("src/lib.rs"), "pub fn a() {}\npub fn b() {}\n").unwrap();
        let s1 = stamp(root, &loaded).unwrap();
        let t1 = tree_stamp(&[root], "services");
        assert_ne!(s1, s0);
        assert_ne!(t1, t0);
        assert_ne!(tree_stamp(&[root], "other"), t1);

        fs::write(root.join(".svelo/coverage.json"), "{\"files\":[]}").unwrap();
        let s2 = stamp(root, &loaded).unwrap();
        assert_ne!(s2, s1);

        fs::write(root.join("Cargo.lock"), "version = 4\n").unwrap();
        let s3 = stamp(root, &loaded).unwrap();
        assert_ne!(s3, s2);

        let mut modified_cfg = loaded;
        modified_cfg.config.modules.depth += 1;
        assert_ne!(stamp(root, &modified_cfg).unwrap(), s3);
    }

    #[test]
    fn tree_stamp_ignores_missing_roots_and_symlink_loops() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does-not-exist");
        let empty_stamp = tree_stamp(&[missing.as_path()], "services");
        assert!(empty_stamp.ends_with(":0"));

        fs::write(tmp.path().join("a.txt"), "hello").unwrap();
        let before = tree_stamp(&[tmp.path()], "services");
        assert!(before.ends_with(":1"));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path(), tmp.path().join("self_loop")).unwrap();
            let after = tree_stamp(&[tmp.path()], "services");
            assert_eq!(after, before);
        }
    }

    #[test]
    fn cached_analyzers_hit_invalidate_on_change_and_do_not_poison_on_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn one() {}\n").unwrap();
        let loaded = svelo_engine::load_config(None, root).unwrap();

        // Cache hit returns identical Arc; modifying a file invalidates and returns a fresh Arc.
        let svc1 = cached_services(root).unwrap();
        let svc2 = cached_services(root).unwrap();
        assert!(Arc::ptr_eq(&svc1, &svc2));

        let ui1 = cached_ui_flow(root, root, &loaded).unwrap();
        let ui2 = cached_ui_flow(root, root, &loaded).unwrap();
        assert!(Arc::ptr_eq(&ui1, &ui2));

        let dm1 = cached_domain_model(root, root, &loaded).unwrap();
        let dm2 = cached_domain_model(root, root, &loaded).unwrap();
        assert!(Arc::ptr_eq(&dm1, &dm2));

        fs::write(
            root.join("src/lib.rs"),
            "pub fn one() {}\npub fn two() {}\n",
        )
        .unwrap();
        let svc3 = cached_services(root).unwrap();
        let ui3 = cached_ui_flow(root, root, &loaded).unwrap();
        let dm3 = cached_domain_model(root, root, &loaded).unwrap();
        assert!(!Arc::ptr_eq(&svc1, &svc3));
        assert!(!Arc::ptr_eq(&ui1, &ui3));
        assert!(!Arc::ptr_eq(&dm1, &dm3));

        // Failed analysis on a missing path must return Err without poisoning subsequent calls.
        let missing = root.join("nonexistent_subdir");
        assert!(cached_services(&missing).is_err());
        fs::create_dir_all(&missing).unwrap();
        let recovered = cached_services(&missing).unwrap();
        assert!(Arc::ptr_eq(&recovered, &cached_services(&missing).unwrap()));
    }
}
