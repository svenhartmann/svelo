//! The last call analysis per project root on disk, so a new process (CLI
//! run, app start) does not run the compiler tools again while sources,
//! build contexts, settings and installed tools are unchanged. Covers every
//! language at once. One file per root in the user's cache directory, not in
//! the project: `<cache>/calls/<sha256(root)>.json`, holding the hash of the
//! memo key and the result.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use svelo_core::{CallAnalysis, CanonicalPath};

/// Larger files are neither written nor read.
const MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// Roots kept; the least recently written go first (test runs analyse
/// many temporary roots).
const MAX_FILES: usize = 64;

/// Executables whose installation or upgrade changes what the analyzers find.
const TOOLS: &[&str] = &[
    "dotnet",
    "java",
    "javac",
    "node",
    "tsc",
    "python",
    "python3",
    "go",
    "php",
    "swift",
    "rust-analyzer",
];
/// Variables that select tools or what they read. Not `PATH` itself: it
/// differs between a terminal and the desktop app; the tools it resolves to
/// are part of the stamp.
const TOOL_VARS: &[&str] = &[
    "JAVA_HOME",
    "DOTNET_ROOT",
    "GOROOT",
    "SVELO_GO",
    "ARCHGUARD_GO",
    "SVELO_PYTHON",
    "ARCHGUARD_PYTHON",
    "SVELO_RUST_ANALYZER",
    "ARCHGUARD_RUST_ANALYZER",
    "SVELO_TRUST_PROJECT_COMPILER",
    "ARCHGUARD_TRUST_PROJECT_COMPILER",
];

#[derive(Serialize)]
struct Writing<'a> {
    key: &'a str,
    calls: &'a CallAnalysis,
}

#[derive(Deserialize)]
struct Reading {
    key: String,
    calls: CallAnalysis,
}

/// Notes of an analyzer that ended unavailable because of a limit, a crash,
/// or a concurrent edit: a later run may succeed.
const TRANSIENT: &[&str] = &[
    "exceed",
    "timed out",
    "timeout",
    "panick",
    "killed",
    "changed during analysis",
    "could not start",
    "failed:",
];

/// Whether any analyzer ended unavailable due to a transient failure: keep
/// the result neither in memory nor on disk so a retry can succeed.
pub(crate) fn transient_failure(calls: &CallAnalysis) -> bool {
    calls.analyzers.iter().any(|a| {
        a.status == "unavailable"
            && a.diagnostics.iter().any(|d| {
                let d = d.to_lowercase();
                TRANSIENT.iter().any(|t| d.contains(t))
            })
    })
}

/// Whether a later run would give the same result, so it may be kept across
/// processes: not while a rust-analyzer index is still being built, not when
/// an analyzer hit a transient failure. A tool that is not installed is
/// kept; installing it changes the key ([`tool_stamp`]).
pub(crate) fn keepable(calls: &CallAnalysis) -> bool {
    let pending = crate::rust_scip::background::PENDING;
    let notes = || {
        calls
            .diagnostics
            .iter()
            .chain(calls.analyzers.iter().flat_map(|a| &a.diagnostics))
    };
    !transient_failure(calls) && !notes().any(|d| d.contains(pending))
}

/// The file key: the memo key, this build, the installed tools and the
/// rust-analyzer index kept for `root`.
pub(crate) fn key(root: &Path, memo_key: &str) -> String {
    hex(Sha256::new()
        .chain_update(build_stamp())
        .chain_update([0])
        .chain_update(memo_key)
        .chain_update([0])
        .chain_update(tool_stamp())
        .chain_update(crate::rust_scip::disk::index_stamp(root))
        .finalize()
        .as_slice())
}

/// Crate version and source hash of `svelo-semantic` (`build.rs`), shared
/// across CLI, MCP and Desktop binaries built from the same sources while
/// invalidating whenever an analyzer or helper changes under the same version.
fn build_stamp() -> String {
    format!(
        "svelo {} {}",
        env!("CARGO_PKG_VERSION"),
        env!("SVELO_SEMANTIC_BUILD")
    )
}

/// Whether `exe` sits in Cargo's test binary layout: `target/*/deps/<bin>` or
/// `target/*/build/<crate>/<hash>/out/<bin>` (Cargo 1.100+).
fn is_test_binary(exe: &Path) -> bool {
    let Some(parent) = exe.parent() else {
        return false;
    };
    if parent.ends_with("deps") {
        return true;
    }
    let is_hex_hash = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    parent.ends_with("out")
        && exe.ancestors().nth(2).is_some_and(is_hex_hash)
        && exe
            .ancestors()
            .nth(4)
            .is_some_and(|p| p.file_name().is_some_and(|n| n == "build"))
}

/// The cache directory; none for cargo's test binaries unless
/// `SVELO_CACHE_DIR` names one, so test runs do not fill the user's cache
/// with temporary roots.
fn dir() -> Option<PathBuf> {
    let test_binary = cfg!(test)
        || std::env::current_exe()
            .ok()
            .is_some_and(|e| is_test_binary(&e));
    if test_binary && svelo_core::env::var_os("CACHE_DIR").is_none() {
        return None;
    }
    crate::rust_scip::disk::cache_dir()
}

/// The kept result for `root` when it was stored under `key`.
pub(crate) fn load(root: &Path, key: &str) -> Option<CallAnalysis> {
    load_in(&dir()?, root, key)
}

fn load_in(dir: &Path, root: &Path, key: &str) -> Option<CallAnalysis> {
    read(&file(dir, "", root), key)
}

/// [`load`] of one analyzer's own result (`part`, e.g. `csharp`) for a
/// caller that asks for it alone; kept in a file of its own.
pub(crate) fn load_part(part: &str, root: &Path, key: &str) -> Option<CallAnalysis> {
    read(&file(&dir()?, part, root), key)
}

/// [`store`] of one analyzer's own result, see [`load_part`].
pub(crate) fn store_part(part: &str, root: &Path, key: &str, calls: &CallAnalysis) {
    if let Some(dir) = dir() {
        let _ = write(&file(&dir, part, root), key, calls);
    }
}

fn read(path: &Path, key: &str) -> Option<CallAnalysis> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let kept: Reading = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (kept.key == key).then_some(kept.calls)
}

/// Keep `calls` for `root` under `key`, replacing the file atomically. A
/// failed write only costs the next process an analysis run.
pub(crate) fn store(root: &Path, key: &str, calls: &CallAnalysis) {
    if let Some(dir) = dir() {
        let _ = store_in(&dir, root, key, calls);
    }
}

fn store_in(dir: &Path, root: &Path, key: &str, calls: &CallAnalysis) -> std::io::Result<()> {
    write(&file(dir, "", root), key, calls)
}

fn write(path: &Path, key: &str, calls: &CallAnalysis) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&Writing { key, calls })?;
    if bytes.len() as u64 > MAX_BYTES {
        return Ok(());
    }
    let parent = path.parent().expect("a file in the calls directory");
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.persist(path).map_err(|e| e.error)?;
    prune(parent, path);
    Ok(())
}

/// Remove all but the [`MAX_FILES`] most recently written files, never
/// `written` (the time resolution may tie it with older files).
fn prune(dir: &Path, written: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(_, path)| path != written)
        .collect();
    if files.len() >= MAX_FILES {
        files.sort();
        for (_, path) in &files[..=files.len() - MAX_FILES] {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `<dir>/calls/<sha256(part + root)>.json`; the whole result has `part` "".
fn file(dir: &Path, part: &str, root: &Path) -> PathBuf {
    let root = root.canonical().unwrap_or_else(|_| root.to_path_buf());
    let name = hex(&Sha256::new()
        .chain_update(part)
        .chain_update(root.to_string_lossy().as_bytes())
        .finalize());
    dir.join("calls").join(format!("{name}.json"))
}

/// The tool variables and, per tool found on `PATH`, its path, size and
/// modification time: installing, removing or upgrading a tool changes it.
/// Reads directory entries only, starts no process.
fn tool_stamp() -> String {
    let mut out = String::new();
    for var in TOOL_VARS {
        let value = std::env::var_os(var).unwrap_or_default();
        out.push_str(&format!("{var}={}\n", value.to_string_lossy()));
    }
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    for tool in TOOLS {
        let found = dirs.iter().find_map(|dir| {
            suffixes.iter().find_map(|suffix| {
                let path = dir.join(format!("{tool}{suffix}"));
                let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
                Some(format!(
                    "{} {} {:?}",
                    path.display(),
                    meta.len(),
                    meta.modified().ok()
                ))
            })
        });
        out.push_str(&format!("{tool}: {}\n", found.unwrap_or_default()));
    }
    out
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(status: &str) -> CallAnalysis {
        CallAnalysis {
            status: status.into(),
            files: 3,
            ..Default::default()
        }
    }

    #[test]
    fn a_kept_result_is_read_back_only_under_its_key() {
        let cache = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        store_in(cache.path(), root.path(), "k1", &calls("partial")).unwrap();
        assert_eq!(
            load_in(cache.path(), root.path(), "k1"),
            Some(calls("partial"))
        );
        assert_eq!(
            load_in(cache.path(), root.path(), "k2"),
            None,
            "another key"
        );
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            load_in(cache.path(), other.path(), "k1"),
            None,
            "another root"
        );
    }

    /// One analyzer's own result (the C# analysis the UI flow asks for
    /// alone) has its own file; the whole result keeps its file name, so
    /// existing caches stay valid.
    #[test]
    fn a_part_is_kept_beside_the_whole_result_of_its_root() {
        let cache = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        store_in(cache.path(), root.path(), "k", &calls("partial")).unwrap();
        let part = file(cache.path(), "csharp", root.path());
        write(&part, "k", &calls("complete")).unwrap();
        assert_eq!(
            load_in(cache.path(), root.path(), "k"),
            Some(calls("partial"))
        );
        assert_eq!(read(&part, "k"), Some(calls("complete")));
        let canonical = root.path().canonical().unwrap();
        let name = hex(&Sha256::digest(canonical.to_string_lossy().as_bytes()));
        assert!(file(cache.path(), "", root.path()).ends_with(format!("{name}.json")));
        assert_ne!(part, file(cache.path(), "", root.path()));
    }

    #[test]
    fn only_the_most_recent_roots_are_kept() {
        let cache = tempfile::tempdir().unwrap();
        let roots: Vec<_> = (0..MAX_FILES + 2)
            .map(|_| tempfile::tempdir().unwrap())
            .collect();
        for root in &roots {
            store_in(cache.path(), root.path(), "k", &calls("partial")).unwrap();
        }
        let kept = std::fs::read_dir(cache.path().join("calls"))
            .unwrap()
            .count();
        assert_eq!(kept, MAX_FILES);
    }

    fn with_analyzer(status: &str, diagnostic: &str) -> CallAnalysis {
        CallAnalysis {
            status: "partial".into(),
            analyzers: vec![svelo_core::CallAnalyzer {
                language: "csharp".into(),
                backend: "roslyn".into(),
                status: status.into(),
                files: 1,
                version: None,
                project: None,
                diagnostics: vec![diagnostic.into()],
            }],
            ..Default::default()
        }
    }

    /// A result that a later run could complete is not kept across
    /// processes: a time or size limit hit, or a pending rust-analyzer index.
    /// A tool that is not installed is kept (its installation changes the key).
    #[test]
    fn only_results_a_later_run_would_repeat_are_kept() {
        assert!(keepable(&with_analyzer("partial", "Calls: 3 sites")));
        assert!(keepable(&with_analyzer(
            "unavailable",
            "No installed TypeScript compiler found."
        )));
        assert!(!keepable(&with_analyzer(
            "unavailable",
            "C# analyze exceeded its 600 second or 64 MiB output limit"
        )));
        assert!(!keepable(&with_analyzer(
            "unavailable",
            "C# source or project context changed during analysis; refresh to retry."
        )));
        assert!(!keepable(&with_analyzer(
            "unavailable",
            "C# analyze failed: exit status 1"
        )));
        assert!(!keepable(&with_analyzer(
            "partial",
            crate::rust_scip::background::PENDING
        )));
    }

    #[test]
    fn the_key_covers_this_build_without_executable_path() {
        let stamp = build_stamp();
        assert!(stamp.contains("svelo"), "{stamp}");
        assert!(stamp.contains(env!("SVELO_SEMANTIC_BUILD")), "{stamp}");
        let exe = std::env::current_exe().unwrap();
        assert!(
            !stamp.contains(&exe.display().to_string()),
            "CLI, MCP and Desktop must share the same build stamp: {stamp}"
        );
    }

    #[test]
    fn test_binary_detection_covers_both_cargo_layouts() {
        assert!(is_test_binary(Path::new("/repo/target/debug/deps/app-123")));
        assert!(is_test_binary(Path::new(
            "/repo/target/debug/build/svelo-semantic/871fdbac7199dcf8/out/svelo_semantic-871fdbac7199dcf8"
        )));
        assert!(!is_test_binary(Path::new("/usr/local/bin/svelo")));
        assert!(!is_test_binary(Path::new("/opt/build/out/svelo")));
    }

    #[test]
    fn prune_ignores_non_json_temp_files() {
        let cache = tempfile::tempdir().unwrap();
        let calls_dir = cache.path().join("calls");
        std::fs::create_dir_all(&calls_dir).unwrap();
        let temp = calls_dir.join(".tmp12345");
        std::fs::write(&temp, b"in-flight").unwrap();
        let roots: Vec<_> = (0..MAX_FILES + 2)
            .map(|_| tempfile::tempdir().unwrap())
            .collect();
        for root in &roots {
            store_in(cache.path(), root.path(), "k", &calls("partial")).unwrap();
        }
        assert!(temp.is_file(), "in-flight temp file must not be pruned");
    }

    #[test]
    fn the_key_covers_memo_key_and_tools() {
        let root = Path::new("/r");
        assert_eq!(key(root, "a"), key(root, "a"));
        assert_ne!(key(root, "a"), key(root, "b"));
        assert!(tool_stamp().contains("JAVA_HOME="));
        assert!(tool_stamp().contains("dotnet: "));
    }
}
