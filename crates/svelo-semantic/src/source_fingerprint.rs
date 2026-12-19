//! Source fingerprinting and cheap mtime change stamps shared by the graph
//! cache and semantic call memoization (ADR 0026).

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use svelo_core::{Config, SveloError};
use svelo_extract::{Lang, SourceFile, walk_files};

use crate::rust_imports::hash_manifests;

/// SHA-256 over the canonical byte stream of `(project, content_hash, rel_path, mtime, len)`
/// per file, files sorted by `rel_path` — independent of walker order. A file
/// whose metadata or bytes cannot be read (e.g. vanished between walk and
/// hashing) is hashed as a distinct sentinel state, never as a panic.
pub fn fingerprint(files: &[SourceFile]) -> String {
    let mut sources: Vec<&SourceFile> = files.iter().collect();
    sources.sort_unstable_by_key(|file| file.rel_path.as_str());

    let chunks = svelo_flow_common::parallel::map_chunks(&sources, 16, |chunk| {
        let mut buf = [0u8; 64 * 1024];
        chunk
            .iter()
            .map(|file| FileStamp::hash_file(&file.path, &mut buf))
            .collect::<Vec<_>>()
    });
    let mut hasher = Sha256::new();
    for (file, (stamp, content)) in sources.iter().zip(chunks.into_iter().flatten()) {
        // A new or moved build manifest renames the project's files (ADR 0010).
        hasher.update(file.project.as_bytes());
        hasher.update(b"\0");
        match content {
            Some((len, digest)) => {
                hasher.update([1]);
                hasher.update(len.to_le_bytes());
                hasher.update(digest);
            }
            None => hasher.update([0]),
        }
        hasher.update(file.rel_path.as_bytes());
        hasher.update(b"\0");
        match stamp {
            FileStamp::Missing => hasher.update(b"-"),
            FileStamp::Stamped { secs, nanos, len } => {
                hasher.update(secs.to_le_bytes());
                hasher.update(nanos.to_le_bytes());
                hasher.update(len.to_le_bytes());
            }
        }
        hasher.update(b"\n");
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Content identity of the configured source set, without extraction or analysis.
pub fn source_fingerprint(root: &Path, config: &Config) -> Result<String, SveloError> {
    let files = walk_files(root, config)?;
    Ok(source_fingerprint_for(root, &files))
}

/// [`source_fingerprint`] over an already-walked file slice.
pub fn source_fingerprint_for(root: &Path, files: &[SourceFile]) -> String {
    let mut hash = Sha256::new();
    hash.update(fingerprint(files));
    hash_manifests(
        root,
        files
            .iter()
            .filter(|file| file.lang == Lang::Rust)
            .map(|file| file.rel_path.as_str()),
        &mut hash,
    );
    format!("{:x}", hash.finalize())
}

/// Cheap change detector for polling: hash of `(rel_path, mtime, len)` of
/// the configured source set, no file reads. Unequal stamps only mean
/// "look closer" ([`source_content_fingerprint`]); equal stamps mean unchanged.
pub fn source_stamp(root: &Path, config: &Config) -> Result<String, SveloError> {
    let mut files = walk_files(root, config)?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let mut hash = Sha256::new();
    for file in &files {
        hash.update(file.rel_path.as_bytes());
        hash.update(b"\0");
        hash.update(file.project.as_bytes());
        hash.update(b"\0");
        match FileStamp::of_path(&file.path) {
            FileStamp::Missing => hash.update(b"-"),
            FileStamp::Stamped { secs, nanos, len } => {
                hash.update(secs.to_le_bytes());
                hash.update(nanos.to_le_bytes());
                hash.update(len.to_le_bytes());
            }
        }
        hash.update(b"\n");
    }
    hash_manifests(
        root,
        files
            .iter()
            .filter(|file| file.lang == Lang::Rust)
            .map(|file| file.rel_path.as_str()),
        &mut hash,
    );
    Ok(format!("{:x}", hash.finalize()))
}

/// Hash of the configured source set's paths, projects and bytes, without
/// mtimes: a touch keeps it, an edit changes it. Not the cache key.
pub fn source_content_fingerprint(root: &Path, config: &Config) -> Result<String, SveloError> {
    let mut files = walk_files(root, config)?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let chunks = svelo_flow_common::parallel::map_chunks(&files, 16, |chunk| {
        let mut buf = [0u8; 64 * 1024];
        chunk
            .iter()
            .map(|file| FileStamp::hash_file(&file.path, &mut buf).1)
            .collect::<Vec<_>>()
    });
    let mut hash = Sha256::new();
    for (file, content) in files.iter().zip(chunks.into_iter().flatten()) {
        hash.update(file.rel_path.as_bytes());
        hash.update(b"\0");
        hash.update(file.project.as_bytes());
        hash.update(b"\0");
        match content {
            Some((len, digest)) => {
                hash.update([1]);
                hash.update(len.to_le_bytes());
                hash.update(digest);
            }
            None => hash.update([0]),
        }
    }
    hash_manifests(
        root,
        files
            .iter()
            .filter(|file| file.lang == Lang::Rust)
            .map(|file| file.rel_path.as_str()),
        &mut hash,
    );
    Ok(format!("{:x}", hash.finalize()))
}

/// The hashed state of one file, or a sentinel when it cannot be stat'ed.
pub enum FileStamp {
    Missing,
    Stamped { secs: i64, nanos: u32, len: u64 },
}

impl FileStamp {
    /// Single-open `fstat` + streaming SHA-256 of one file into a caller-owned
    /// buffer, avoiding extra `stat` syscalls and per-file heap allocations.
    fn hash_file(path: &Path, buf: &mut [u8]) -> (Self, Option<(u64, [u8; 32])>) {
        use std::io::Read;
        let Ok(mut file) = fs::File::open(path) else {
            return (Self::Missing, None);
        };
        let stamp = file
            .metadata()
            .ok()
            .map(|m| Self::from_metadata(&m))
            .unwrap_or(Self::Missing);
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        loop {
            match file.read(buf) {
                Ok(0) => return (stamp, Some((total, hasher.finalize().into()))),
                Ok(n) => {
                    total += n as u64;
                    hasher.update(&buf[..n]);
                }
                Err(_) => return (stamp, None),
            }
        }
    }

    fn from_metadata(metadata: &fs::Metadata) -> Self {
        let Ok(modified) = metadata.modified() else {
            return Self::Missing;
        };
        let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
            return Self::Missing;
        };
        Self::Stamped {
            secs: since_epoch.as_secs() as i64,
            nanos: since_epoch.subsec_nanos(),
            len: metadata.len(),
        }
    }

    pub fn of_path(path: &Path) -> Self {
        fs::metadata(path)
            .ok()
            .map(|m| Self::from_metadata(&m))
            .unwrap_or(Self::Missing)
    }
}
