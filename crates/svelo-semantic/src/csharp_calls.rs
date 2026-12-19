//! Optional Roslyn analysis with SDK-local assemblies and explicit source input.
//! Only our helper is compiled. No project build, restore, analyzer or generator
//! is executed. Unsupported project context is represented as partial coverage.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use svelo_core::CanonicalPath;

use crate::call_support::disk;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use svelo_core::{CallAnalysis, CallAnalyzer, Config};
use svelo_extract::{CsExtractor, Extractor, Lang, strip_root};
use svelo_flow_common::text_decode::{Decoded, decode_text};

use crate::call_skips::with_skipped;
use crate::csharp_context::{part, read_limited};

const HELPER: &str = include_str!("SveloCallScanner.cs");
/// Bounds for one helper process, grown with the analyzed source text. File
/// counts mislead: dotnet/roslyn averages 8 KB per file, its C# compiler 21 KB.
/// Both took 1.2-1.3 s per MB and produced 2-3.5x their size as transport; the
/// factors keep at least twice that headroom.
#[derive(Clone, Copy)]
struct Limits {
    time: Duration,
    output: u64,
    expanded: usize,
}

impl Limits {
    fn for_source_bytes(bytes: u64) -> Self {
        Self {
            time: Duration::from_millis((bytes * 3 / 1000).max(45_000)),
            output: (bytes * 8).clamp(64 << 20, 1 << 30),
            expanded: (bytes * 16).clamp(256 << 20, 4 << 30) as usize,
        }
    }
}
// 1 GiB in hex for every runtime thread: dotnet/roslyn's long `or` patterns
// overflow the default stack while binding. Only the used depth is committed.
const HELPER_STACK: &str = "40000000";
type CacheEntry = Option<([u8; 32], CallAnalysis)>;
static CACHE: OnceLock<Mutex<CacheEntry>> = OnceLock::new();

struct Input {
    manifest: Value,
    fingerprint: [u8; 32],
    files: usize,
    source_bytes: u64,
    /// One message per source file left out of the analysis.
    skipped: Vec<String>,
}
#[derive(Debug)]
struct Sdk {
    executable: PathBuf,
    path: PathBuf,
    home: PathBuf,
    major: u32,
    references: PathBuf,
    version: String,
}

#[tracing::instrument(skip_all)]
pub fn analyze_csharp_calls(root: &Path, config: &Config) -> CallAnalysis {
    let mut input = match prepare(root, config) {
        Ok(input) => input,
        Err(error) => return unavailable(0, error),
    };
    if input.files == 0 && !input.skipped.is_empty() {
        return unavailable(0, input.skipped.join("; "));
    }
    if input.files == 0 {
        return CallAnalysis {
            java_release: 0,
            ..CallAnalysis::default()
        };
    }
    let sdk = match sdk() {
        Ok(sdk) => sdk,
        Err(error) => return unavailable(input.files, error),
    };
    input.manifest["dotnet_root"] = json!(sdk.home);
    input.manifest["sdk_version"] = json!(sdk.version);
    let fingerprint = with_sdk(input.fingerprint, &sdk);
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let disk_key = disk_key(root, &fingerprint);
    if let Some(kept) = kept(cache, root, fingerprint, &disk_key) {
        return kept;
    }
    let analysis = run_helper(&input, &sdk)
        .map(|analysis| with_skipped(analysis, &input.skipped))
        .unwrap_or_else(|error| unavailable(input.files, error));
    let analysis = match prepare(root, config) {
        Ok(after) if after.fingerprint == input.fingerprint => analysis,
        _ => unavailable(
            input.files,
            "C# source or project context changed during analysis; refresh to retry.".into(),
        ),
    };
    // A failure may be transient (timeout, concurrent edit): keep it retryable.
    if analysis.status != "unavailable"
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((fingerprint, analysis.clone()));
        disk::store_part(DISK_PART, root, &disk_key, &analysis);
    }
    analysis
}

/// The C# result's own file in the call cache: the UI flow asks for it
/// alone, and a new process would otherwise run the helper again even when
/// the whole call analysis came from disk.
const DISK_PART: &str = "csharp";

/// The result for `fingerprint` from this process, else from disk.
fn kept(
    cache: &Mutex<CacheEntry>,
    root: &Path,
    fingerprint: [u8; 32],
    disk_key: &str,
) -> Option<CallAnalysis> {
    if let Ok(guard) = cache.lock()
        && let Some((previous, analysis)) = &*guard
        && *previous == fingerprint
    {
        return Some(analysis.clone());
    }
    let kept = disk::load_part(DISK_PART, root, disk_key)?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((fingerprint, kept.clone()));
    }
    Some(kept)
}

fn disk_key(root: &Path, fingerprint: &[u8; 32]) -> String {
    disk::key(root, &format!("csharp {}", disk::hex(fingerprint)))
}

/// Live-view inputs include method bodies and project metadata even when the
/// source import graph remains unchanged. Missing toolchains remain observable.
pub fn csharp_calls_fingerprint(root: &Path, config: &Config) -> Result<[u8; 32], String> {
    let input = prepare(root, config)?;
    if input.files == 0 {
        return Ok(input.fingerprint);
    }
    match sdk() {
        Ok(sdk) => Ok(with_sdk(input.fingerprint, &sdk)),
        Err(error) => {
            let mut hash = Sha256::new();
            part(&mut hash, &input.fingerprint);
            part(&mut hash, error.as_bytes());
            Ok(hash.finalize().into())
        }
    }
}

fn unavailable(files: usize, message: String) -> CallAnalysis {
    CallAnalysis {
        status: "unavailable".into(),
        java_release: 0,
        files,
        diagnostics: vec![message.clone()],
        analyzers: vec![CallAnalyzer {
            language: "csharp".into(),
            backend: "roslyn".into(),
            status: "unavailable".into(),
            files,
            version: None,
            project: None,
            diagnostics: vec![message],
        }],
        ..CallAnalysis::default()
    }
}
const SOURCE_LIMIT: u64 = 16 * 1024 * 1024;

/// shortcut: only a file that cannot be read or is broken UTF-16 is left out;
/// non-UTF-8 text without a byte order mark reads lossy, add a diagnostic for
/// it when the replaced characters start to matter to a consumer.
fn read_source(path: &Path) -> Result<String, String> {
    match decode_text(&read_limited(path, SOURCE_LIMIT)?) {
        Decoded::Clean(text) | Decoded::Lossy(text) => Ok(text),
        Decoded::Unreadable => Err("not decodable (broken UTF-16)".into()),
    }
}

/// The text of a source file, or `None` after recording why it is left out.
/// The fingerprint sees the skip, so fixing the file invalidates the cache.
fn read_or_skip(
    path: &Path,
    rel: &str,
    hash: &mut Sha256,
    skipped: &mut Vec<String>,
) -> Option<String> {
    let why = match read_source(path) {
        Ok(content) => return Some(content),
        Err(why) => why,
    };
    part(hash, format!("skipped:{}:{why}", path.display()).as_bytes());
    skipped.push(format!("C# source {rel} skipped: {why}"));
    None
}

fn prepare(root: &Path, config: &Config) -> Result<Input, String> {
    let root = root.canonical().map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err("C# project path is not a directory".into());
    }
    let mut hash = Sha256::new();
    part(&mut hash, HELPER.as_bytes());
    part(&mut hash, root.to_string_lossy().as_bytes());
    part(
        &mut hash,
        &serde_json::to_vec(&config.semantic.csharp).map_err(|e| e.to_string())?,
    );
    let enabled = config.project.languages.is_empty()
        || config
            .project
            .languages
            .iter()
            .any(|s| s == "auto" || s == "cs" || s == "csharp");
    let mut sources = Vec::new();
    let mut skipped = Vec::new();
    let mut source_bytes = 0;
    if enabled {
        let walked = svelo_extract::walk_files(&root, config).map_err(|e| e.to_string())?;
        for file in walked.into_iter().filter(|f| f.lang == Lang::CSharp) {
            let path = file.path.canonical().map_err(|e| e.to_string())?;
            if !path.starts_with(&root) {
                return Err("C# source resolves outside the analysis root".into());
            }
            let Some(content) = read_or_skip(&path, &file.rel_path, &mut hash, &mut skipped) else {
                continue;
            };
            let stripped = strip_root(&file.rel_path, &config.project.source_roots);
            let extraction = CsExtractor.extract(&stripped, &content);
            let node = svelo_extract::file_node_name(&file, &stripped, &extraction.declarations);
            part(&mut hash, path.to_string_lossy().as_bytes());
            part(&mut hash, stripped.as_bytes());
            part(&mut hash, node.as_bytes());
            part(&mut hash, content.as_bytes());
            source_bytes += content.len() as u64;
            sources.push(json!({"path":path,"file":stripped,"graph_node":node}));
        }
    }
    if !sources.is_empty() {
        crate::csharp_context::hash_context(&mut hash, &root)?;
    }
    Ok(Input {
        files: sources.len(),
        source_bytes,
        skipped,
        manifest: json!({"root":root, "sources":sources,
            "project":config.semantic.csharp.project,
            "configuration":config.semantic.csharp.configuration,
            "target_framework":config.semantic.csharp.target_framework}),
        fingerprint: hash.finalize().into(),
    })
}

fn version(name: &str) -> Option<(u32, u32, u32)> {
    let mut pieces = name.split('.').map(str::parse::<u32>);
    let value = (
        pieces.next()?.ok()?,
        pieces.next()?.ok()?,
        pieces.next()?.ok()?,
    );
    if pieces.next().is_some() {
        return None;
    }
    Some(value)
}
fn sdk() -> Result<Sdk, String> {
    let executable = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|p| {
            p.join(if cfg!(windows) {
                "dotnet.exe"
            } else {
                "dotnet"
            })
        })
        .find(|p| p.is_file())
        .ok_or("C# semantic analysis requires .NET SDK 8+ available as dotnet on PATH")?;
    let temporary = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut command = svelo_core::command(&executable);
    command.arg("--list-sdks");
    let output = bounded(
        &mut command,
        temporary.path(),
        "sdks",
        Limits::for_source_bytes(0),
    )?;
    let mut choices = Vec::new();
    for line in String::from_utf8_lossy(&output).lines() {
        let Some((name, parent)) = line.split_once(" [") else {
            continue;
        };
        let Some(v) = version(name) else { continue };
        if v.0 < 8 {
            continue;
        }
        let path = Path::new(parent.trim_end_matches(']')).join(name);
        if path.join("Roslyn/bincore/csc.dll").is_file() {
            choices.push((v, path, name.to_owned()));
        }
    }
    let (v, path, name) = choices.into_iter().max_by_key(|(v, _, _)| *v).ok_or(
        "C# semantic analysis requires an installed .NET SDK 8+ with Roslyn compiler assemblies",
    )?;
    let home = path
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid .NET SDK directory")?
        .to_path_buf();
    let packs = home.join("packs/Microsoft.NETCore.App.Ref");
    let references = fs::read_dir(packs)
        .map_err(|e| format!(".NET SDK reference packs unavailable: {e}"))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let ver = version(name.to_str()?)?;
            let reference = entry.path().join(format!("ref/net{}.0", v.0));
            (ver.0 == v.0 && reference.is_dir()).then_some((ver, reference))
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, p)| p)
        .ok_or("Matching .NET SDK reference pack unavailable")?;
    Ok(Sdk {
        executable,
        path,
        home,
        major: v.0,
        references,
        version: name,
    })
}
fn with_sdk(input: [u8; 32], sdk: &Sdk) -> [u8; 32] {
    let mut hash = Sha256::new();
    part(&mut hash, &input);
    for path in [&sdk.path, &sdk.references, &sdk.home.join("packs")] {
        part(&mut hash, path.to_string_lossy().as_bytes());
        if let Ok(meta) = fs::metadata(path) {
            part(
                &mut hash,
                format!("{:?}:{}", meta.modified(), meta.len()).as_bytes(),
            );
        }
    }
    part(&mut hash, sdk.version.as_bytes());
    hash.finalize().into()
}

fn bounded(
    command: &mut Command,
    directory: &Path,
    phase: &str,
    limits: Limits,
) -> Result<Vec<u8>, String> {
    let stdout = directory.join(format!("{phase}.out"));
    let stderr = directory.join(format!("{phase}.err"));
    command
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(File::create(&stdout).map_err(|e| e.to_string())?)
        .stderr(File::create(&stderr).map_err(|e| e.to_string())?)
        .env("DOTNET_CLI_HOME", directory)
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1");
    for name in [
        "DOTNET_STARTUP_HOOKS",
        "DOTNET_ADDITIONAL_DEPS",
        "DOTNET_SHARED_STORE",
    ] {
        command.env_remove(name);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("C# {phase} could not start: {e}"))?;
    let outputs = [stdout.as_path(), stderr.as_path()];
    let status = match crate::go_calls::wait(&mut child, &outputs, limits.time, limits.output) {
        Ok(status) => status,
        Err(crate::go_calls::Stop::Failed(error)) => return Err(error.to_string()),
        Err(_) => {
            return Err(format!(
                "C# {phase} exceeded its {} second or {} MiB output limit; import analysis remains available",
                limits.time.as_secs(),
                limits.output >> 20
            ));
        }
    };
    let mut bytes = Vec::new();
    File::open(&stdout)
        .map_err(|e| e.to_string())?
        .take(limits.output + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limits.output {
        return Err(format!(
            "C# helper output exceeds {} MiB",
            limits.output >> 20
        ));
    }
    if !status.success() {
        let mut errors = String::new();
        File::open(&stderr)
            .map_err(|e| e.to_string())?
            .take(3000)
            .read_to_string(&mut errors)
            .map_err(|e| e.to_string())?;
        return Err(format!(
            "C# {phase} failed: {} {errors}",
            String::from_utf8_lossy(&bytes)
                .chars()
                .take(1500)
                .collect::<String>()
        ));
    }
    Ok(bytes)
}
#[tracing::instrument(skip_all)]
fn run_helper(input: &Input, sdk: &Sdk) -> Result<CallAnalysis, String> {
    let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
    let manifest = directory.path().join("sources.json");
    fs::write(
        &manifest,
        serde_json::to_vec(&input.manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let cache = crate::rust_scip::disk::cache_dir();
    let (binary, _staging) = cached_helper(cache.as_deref(), sdk, directory.path())?;
    let mut run = svelo_core::command(&sdk.executable);
    run.arg(&binary)
        .arg(&manifest)
        .env("DOTNET_DefaultStackSize", HELPER_STACK);
    let limits = Limits::for_source_bytes(input.source_bytes);
    let bytes = bounded(&mut run, directory.path(), "analyze", limits)?;
    let result = decode_helper(&bytes, limits.expanded)?;
    if result.files > input.files || !matches!(result.status.as_str(), "ready" | "partial") {
        return Err("Inconsistent C# source coverage".into());
    }
    Ok(result)
}

/// The compiled helper: `<cache>/csharp-helper/<key>/scanner.dll`, built
/// once per helper source, compile flags, runtime config and SDK, and
/// published by renaming a complete directory, so a run never sees a
/// half-written one. Without a cache directory, it is compiled into `scratch`;
/// when publishing into the cache fails (e.g. antivirus holding the new files),
/// the returned `TempDir` keeps the already-compiled staging directory alive
/// without compiling a second time.
// ponytail: one directory per key, never pruned (about 10 MB each, the
// Roslyn copies), and staging directories of crashed runs stay; prune both
// when SDK updates pile them up.
#[tracing::instrument(skip_all)]
fn cached_helper(
    cache: Option<&Path>,
    sdk: &Sdk,
    scratch: &Path,
) -> Result<(PathBuf, Option<tempfile::TempDir>), String> {
    let fallback = || compile_helper(scratch, sdk).map(|()| (scratch.join("scanner.dll"), None));
    let Some(cache) = cache else {
        return fallback();
    };
    let mut hash = Sha256::new();
    for input in [
        HELPER.as_bytes(),
        &runtime_config(sdk),
        COMPILE_FLAGS.join(" ").as_bytes(),
    ] {
        part(&mut hash, input);
    }
    for input in [&sdk.path, &sdk.references] {
        part(&mut hash, input.to_string_lossy().as_bytes());
    }
    part(&mut hash, sdk.version.as_bytes());
    let key: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let parent = cache.join("csharp-helper");
    let dir = parent.join(key);
    if complete(&dir) {
        return Ok((dir.join("scanner.dll"), None));
    }
    let Ok(staging) = fs::create_dir_all(&parent).and_then(|()| tempfile::tempdir_in(&parent))
    else {
        return fallback();
    };
    compile_helper(staging.path(), sdk)?;
    // Publish atomically; if another process won the race, use its complete dir
    // rather than removing it out from under a running dotnet process.
    if fs::rename(staging.path(), &dir).is_ok() {
        let _ = staging.keep();
        return Ok((dir.join("scanner.dll"), None));
    }
    if complete(&dir) {
        return Ok((dir.join("scanner.dll"), None));
    }
    // An incomplete leftover directory blocked the rename; replace it once.
    if dir.exists() && fs::remove_dir_all(&dir).is_ok() && fs::rename(staging.path(), &dir).is_ok()
    {
        let _ = staging.keep();
        return Ok((dir.join("scanner.dll"), None));
    }
    Ok((staging.path().join("scanner.dll"), Some(staging)))
}

/// Every file a compiled helper directory needs to run.
fn complete(dir: &Path) -> bool {
    [
        "scanner.dll",
        "scanner.runtimeconfig.json",
        "Microsoft.CodeAnalysis.dll",
        "Microsoft.CodeAnalysis.CSharp.dll",
    ]
    .iter()
    .all(|name| dir.join(name).is_file())
}

const COMPILE_FLAGS: [&str; 5] = [
    "/nologo",
    "/noconfig",
    "/nostdlib+",
    "/target:exe",
    "/nullable:enable",
];

/// The helper's `runtimeconfig.json`.
fn runtime_config(sdk: &Sdk) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "runtimeOptions":{"tfm":format!("net{}.0",sdk.major),"framework":{"name":"Microsoft.NETCore.App","version":format!("{}.0.0",sdk.major)},
            // The helper resolves symbols on all cores: the workstation GC
            // throttled that (65 -> 51 s on 1,800 files, measured).
            "configProperties":{"System.GC.Server":true}}}))
    .unwrap()
}

/// Compile the helper into `directory`: `scanner.dll`, its runtime config
/// and the Roslyn assemblies it loads.
fn compile_helper(directory: &Path, sdk: &Sdk) -> Result<(), String> {
    let helper = directory.join("SveloCallScanner.cs");
    let binary = directory.join("scanner.dll");
    fs::write(&helper, HELPER).map_err(|e| e.to_string())?;
    let roslyn = sdk.path.join("Roslyn/bincore");
    let mut compile = svelo_core::command(&sdk.executable);
    compile
        .arg(roslyn.join("csc.dll"))
        .args(COMPILE_FLAGS)
        .arg(format!("/out:{}", binary.display()));
    let mut references = fs::read_dir(&sdk.references)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "dll"))
        .collect::<Vec<_>>();
    for name in [
        "Microsoft.CodeAnalysis.dll",
        "Microsoft.CodeAnalysis.CSharp.dll",
    ] {
        let assembly = roslyn.join(name);
        references.push(assembly.clone());
        fs::copy(&assembly, directory.join(name)).map_err(|e| e.to_string())?;
    }
    references.sort();
    for reference in references {
        compile.arg(format!("/reference:{}", reference.display()));
    }
    compile.arg(&helper);
    bounded(
        &mut compile,
        directory,
        "compile-helper",
        Limits::for_source_bytes(0),
    )?;
    fs::write(
        binary.with_extension("runtimeconfig.json"),
        runtime_config(sdk),
    )
    .map_err(|e| e.to_string())
}

fn decode_helper(bytes: &[u8], expanded_limit: usize) -> Result<CallAnalysis, String> {
    let mut value: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid C# helper result: {e}"))?;
    if value.get("encoding").is_some() {
        if value["encoding"] != "string-references-v1" {
            return Err("Unsupported C# transport encoding".into());
        }
        let mut analysis = value["analysis"].take();
        let strings = value["strings"]
            .as_array()
            .ok_or("Missing C# transport string table")?;
        let mut expanded = 0usize;
        fn expand(
            value: &mut Value,
            strings: &[Value],
            expanded: &mut usize,
            limit: usize,
        ) -> Result<(), String> {
            match value {
                Value::Object(object) if object.len() == 1 && object.contains_key("$str") => {
                    let index = object["$str"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or("Invalid C# string index")?;
                    let text = strings
                        .get(index)
                        .and_then(Value::as_str)
                        .ok_or("Invalid C# string reference")?;
                    *expanded = expanded.saturating_add(text.len());
                    if *expanded > limit {
                        return Err(format!("Expanded C# transport exceeds {} MiB", limit >> 20));
                    }
                    *value = Value::String(text.into());
                }
                Value::Object(object) => {
                    for child in object.values_mut() {
                        expand(child, strings, expanded, limit)?;
                    }
                }
                Value::Array(items) => {
                    for child in items {
                        expand(child, strings, expanded, limit)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        expand(&mut analysis, strings, &mut expanded, expanded_limit)?;
        value = analysis;
    }
    serde_json::from_value(value)
        .map(crate::loop_normalize::normalize_report_loops)
        .map_err(|e| format!("Invalid C# helper analysis: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_grow_with_the_source_text() {
        let small = Limits::for_source_bytes(1 << 20);
        assert_eq!(
            (
                small.time.as_secs(),
                small.output >> 20,
                small.expanded >> 20
            ),
            (45, 64, 256)
        );
        // dotnet/roslyn Microsoft.CodeAnalysis.CSharp: 25 MB, 33 s, 87 MB out.
        let compiler = Limits::for_source_bytes(25_000_000);
        assert_eq!(
            (
                compiler.time.as_secs(),
                compiler.output >> 20,
                compiler.expanded >> 20
            ),
            (75, 190, 381)
        );
        // Whole repository: 112 MB, 134 s, 225 MB transport, 600 MB expanded.
        let roslyn = Limits::for_source_bytes(112_000_000);
        assert_eq!(
            (
                roslyn.time.as_secs(),
                roslyn.output >> 20,
                roslyn.expanded >> 20
            ),
            (336, 854, 1_708)
        );
        let huge = Limits::for_source_bytes(1 << 40);
        assert_eq!((huge.output >> 20, huge.expanded >> 20), (1_024, 4_096));
    }

    #[test]
    fn compact_helper_transport_preserves_source_strings_and_rejects_invalid_indices() {
        let report = json!({"status":"ready","files":1,"classes":[],"methods":[],"calls":[],"diagnostics":[{"$str":0}]});
        let bytes=serde_json::to_vec(&json!({"encoding":"string-references-v1","strings":["source </script> with Unicode ä"],"analysis":report})).unwrap();
        assert_eq!(
            decode_helper(&bytes, Limits::for_source_bytes(1).expanded)
                .unwrap()
                .diagnostics,
            vec!["source </script> with Unicode ä"]
        );
        let invalid = serde_json::to_vec(
            &json!({"encoding":"string-references-v1","strings":[],"analysis":report}),
        )
        .unwrap();
        assert!(decode_helper(&invalid, Limits::for_source_bytes(1).expanded).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn package_references_never_block_on_special_or_huge_files() {
        let packages = tempfile::tempdir().unwrap();
        let fifo = packages.path().join("fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let huge = File::create(packages.path().join("huge")).unwrap();
        huge.set_len(1 << 40).unwrap();
        for (folder, reference) in [
            ("/dev".to_owned(), "zero"),
            (packages.path().display().to_string(), "fifo"),
            (packages.path().display().to_string(), "huge"),
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join("A.cs"), "class A {}").unwrap();
            fs::create_dir(root.path().join("obj")).unwrap();
            fs::write(
                root.path().join("obj/project.assets.json"),
                json!({
                    "packageFolders": {folder: {}},
                    "targets": {"t": {"x/1": {"compile": {reference: {}}}}},
                    "libraries": {"x/1": {"type": "package", "path": "."}},
                })
                .to_string(),
            )
            .unwrap();
            let (send, receive) = std::sync::mpsc::channel();
            let path = root.path().to_path_buf();
            std::thread::spawn(move || {
                let _ = send.send(prepare(&path, &Config::default()).map(|input| input.files));
            });
            let files = receive
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("{reference} blocked the fingerprint"));
            assert_eq!(files, Ok(1));
        }
    }

    #[test]
    fn csharp_input_uses_import_node_mapping_and_hashes_project_context() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src/tests")).unwrap();
        fs::write(
            root.path().join("src/A.cs"),
            "namespace App;\nclass A { void Run() {} }",
        )
        .unwrap();
        fs::write(root.path().join("src/tests/A.cs"), "class Ignored {}").unwrap();
        fs::write(
            root.path().join("App.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\" />",
        )
        .unwrap();
        let config = Config::default();
        let before = prepare(root.path(), &config).unwrap();
        assert_eq!(before.files, 1);
        assert_eq!(before.manifest["sources"][0]["graph_node"], "App/A.cs");
        fs::write(root.path().join("App.csproj"), "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><DefineConstants>CHANGED</DefineConstants></PropertyGroup></Project>").unwrap();
        let after = prepare(root.path(), &config).unwrap();
        assert_ne!(before.fingerprint, after.fingerprint);
        fs::write(
            root.path().join("src/A.cs"),
            "namespace App;\nclass A { void Run() { Run(); } }",
        )
        .unwrap();
        assert_ne!(
            after.fingerprint,
            prepare(root.path(), &config).unwrap().fingerprint
        );
        let mut config = config;
        config.project.languages = vec!["java".into()];
        assert_eq!(prepare(root.path(), &config).unwrap().files, 0);
    }
    #[test]
    fn no_csharp_sources_needs_no_toolchain() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            analyze_csharp_calls(root.path(), &Config::default()).status,
            "not_applicable"
        );
        let failed = analyze_csharp_calls(&root.path().join("absent"), &Config::default());
        assert_eq!(failed.status, "unavailable");
        assert_eq!(failed.java_release, 0);
        assert_eq!(failed.analyzers[0].language, "csharp");
    }
    #[test]
    fn selected_csharp_configuration_changes_fingerprint() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("A.cs"), "class A {}").unwrap();
        let mut config = Config::default();
        let a = prepare(root.path(), &config).unwrap();
        config.semantic.csharp.configuration = "Release".into();
        assert_ne!(
            a.fingerprint,
            prepare(root.path(), &config).unwrap().fingerprint
        );
    }
    #[test]
    fn package_reference_content_and_missing_files_invalidate_cache() {
        let root = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        fs::write(root.path().join("A.cs"), "class A {}").unwrap();
        fs::create_dir(root.path().join("obj")).unwrap();
        fs::write(
            root.path().join("obj/project.assets.json"),
            serde_json::to_vec(&json!({
                "targets":{"net8.0":{"Example/1.0":{"compile":{"lib/net8.0/Example.dll":{}}}}},
                "libraries":{"Example/1.0":{"type":"package","path":"example/1.0"}},
                "packageFolders":{packages.path().to_str().unwrap():{}}
            }))
            .unwrap(),
        )
        .unwrap();
        let config = Config::default();
        let missing = prepare(root.path(), &config).unwrap().fingerprint;
        let dll = packages.path().join("example/1.0/lib/net8.0/Example.dll");
        fs::create_dir_all(dll.parent().unwrap()).unwrap();
        fs::write(&dll, b"version1").unwrap();
        let present = prepare(root.path(), &config).unwrap().fingerprint;
        assert_ne!(
            missing, present,
            "a restored reference must invalidate missing-reference analysis"
        );
        fs::write(&dll, b"version-22").unwrap();
        assert_ne!(
            present,
            prepare(root.path(), &config).unwrap().fingerprint,
            "a replaced assembly (new size and time) must invalidate semantic evidence"
        );
    }

    /// Each package assembly is read once per fingerprint, also when many
    /// projects reference it; a change still invalidates the cache.
    #[test]
    fn a_package_shared_by_projects_still_invalidates_cache() {
        let root = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        fs::write(root.path().join("A.cs"), "class A {}").unwrap();
        let assets = json!({
            "targets":{"net8.0":{"Example/1.0":{"compile":{"lib/net8.0/Example.dll":{}}}}},
            "libraries":{"Example/1.0":{"type":"package","path":"example/1.0"}},
            "packageFolders":{packages.path().to_str().unwrap():{}}
        });
        for project in ["obj", "B/obj"] {
            let obj = root.path().join(project);
            fs::create_dir_all(&obj).unwrap();
            fs::write(obj.join("project.assets.json"), assets.to_string()).unwrap();
        }
        let dll = packages.path().join("example/1.0/lib/net8.0/Example.dll");
        fs::create_dir_all(dll.parent().unwrap()).unwrap();
        fs::write(&dll, b"version1").unwrap();
        let config = Config::default();
        let before = prepare(root.path(), &config).unwrap().fingerprint;
        fs::write(&dll, b"version-22").unwrap();
        assert_ne!(
            before,
            prepare(root.path(), &config).unwrap().fingerprint,
            "a replaced shared assembly must still invalidate semantic evidence"
        );
    }

    /// Real-Roslyn tests run only where a .NET SDK is installed.
    fn project_with(files: &[(&str, &[u8])]) -> Option<tempfile::TempDir> {
        sdk().ok()?;
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        for (name, bytes) in files {
            fs::write(root.path().join("src").join(name), bytes).unwrap();
        }
        Some(root)
    }
    const GOOD: &[u8] = b"class A { void Run() { Helper(); } void Helper() {} }";

    /// The helper is compiled once per helper source and SDK into the cache
    /// directory; a later run reuses that binary instead of compiling again.
    #[test]
    fn the_compiled_helper_is_reused_from_the_cache() {
        let Ok(sdk) = sdk() else {
            return;
        };
        let cache = tempfile::tempdir().unwrap();
        let (first_scratch, second_scratch) =
            (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (first, _) = cached_helper(Some(cache.path()), &sdk, first_scratch.path()).unwrap();
        assert!(first.starts_with(cache.path()), "{}", first.display());
        let built = fs::metadata(&first).unwrap().modified().unwrap();
        let (second, _) = cached_helper(Some(cache.path()), &sdk, second_scratch.path()).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fs::metadata(&second).unwrap().modified().unwrap(),
            built,
            "not compiled again"
        );
        // An incomplete cached directory is replaced on the next build.
        fs::remove_file(&first).unwrap();
        let (rebuilt, _) = cached_helper(Some(cache.path()), &sdk, second_scratch.path()).unwrap();
        assert_eq!(rebuilt, first);
        assert!(rebuilt.is_file());
        // Without a cache directory the helper is compiled into the scratch one.
        let scratch = tempfile::tempdir().unwrap();
        assert!(
            cached_helper(None, &sdk, scratch.path())
                .unwrap()
                .0
                .starts_with(scratch.path())
        );
    }

    /// Generated code (an `<auto-generated>` header or a generated file
    /// name) is compiled and declared, but calls in its bodies are not read:
    /// EF migration designers held most identifiers of a .NET solution.
    /// Lookalikes are read: the word in a file name or in a later comment.
    #[test]
    fn generated_code_is_declared_but_its_calls_are_not_read() {
        let files: &[(&str, &[u8])] = &[
            (
                "Snapshot.cs",
                b"// <auto-generated />\nclass Snapshot { void Build() { Target(); } void Target() {} }",
            ),
            ("Form.Designer.cs", b"class Designed { void Init() { Wire(); } void Wire() {} }"),
            ("DesignerService.cs", b"class DesignerService { void Run() { Named(); } void Named() {} }"),
            (
                "Later.cs",
                b"class Later { void Run() { Commented(); } void Commented() {} }\n// <auto-generated />\n",
            ),
        ];
        let Some(root) = project_with(files) else {
            return;
        };
        let analysis = analyze_csharp_calls(root.path(), &Config::default());
        let called = |name: &str| analysis.calls.iter().any(|c| c.target_label.contains(name));
        let declared = |name: &str| analysis.classes.iter().any(|c| c.name == name);
        assert!(
            declared("Snapshot") && declared("Designed"),
            "{:?}",
            analysis.classes
        );
        assert!(
            called("Named") && called("Commented"),
            "lookalikes are read"
        );
        assert!(
            !called("Target") && !called("Wire"),
            "calls inside generated code: {:?}",
            analysis.calls
        );
    }

    #[test]
    fn an_undecodable_file_skips_only_itself_and_says_so() {
        // Odd byte count after a UTF-16LE mark: decode_text yields Unreadable.
        let Some(root) = project_with(&[("Bad.cs", b"\xFF\xFEa"), ("Good.cs", GOOD)]) else {
            return;
        };
        let analysis = analyze_csharp_calls(root.path(), &Config::default());
        assert_eq!(analysis.status, "partial", "{:?}", analysis.diagnostics);
        assert!(
            analysis
                .calls
                .iter()
                .any(|c| c.target_label.contains("Helper"))
        );
        assert!(
            analysis.diagnostics.iter().any(|d| d.contains("Bad.cs")),
            "{:?}",
            analysis.diagnostics
        );
        assert!(
            analysis.analyzers[0]
                .diagnostics
                .iter()
                .any(|d| d.contains("Bad.cs"))
        );
    }

    #[test]
    fn only_valid_files_give_a_ready_analysis_without_skip_diagnostics() {
        // Latin-1 umlaut in a comment reads lossy, it is not skipped.
        let latin1: &[u8] = b"// \xE4\nclass B { void Run() { Helper(); } void Helper() {} }";
        let Some(root) = project_with(&[("Latin.cs", latin1), ("Good.cs", GOOD)]) else {
            return;
        };
        let analysis = analyze_csharp_calls(root.path(), &Config::default());
        // Without a .csproj the helper itself reports partial; only skips are ours.
        assert_eq!(analysis.files, 2, "{:?}", analysis.diagnostics);
        assert!(analysis.calls.len() >= 2);
        assert!(!analysis.diagnostics.iter().any(|d| d.contains("skipped")));
    }
}
