//! Compiled references (C# assemblies, Java jars and class files) enter the
//! analyzers' fingerprints by size and modification time, not by their bytes:
//! a .NET solution names hundreds of MB of package assemblies, read again on
//! every fingerprint. Replacing a file changes its time; a file rewritten with
//! the same size within the file system's time resolution is not noticed
//! (the rule build tools use).
use sha2::{Digest, Sha256};
use std::fs::Metadata;
use std::time::UNIX_EPOCH;

/// Add `meta`'s size and modification time to `hash`.
pub(crate) fn stamp(hash: &mut Sha256, meta: &Metadata) {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    hash.update(b"stamp");
    hash.update(meta.len().to_le_bytes());
    hash.update(modified.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(path: &std::path::Path) -> [u8; 32] {
        let mut hash = Sha256::new();
        stamp(&mut hash, &std::fs::metadata(path).unwrap());
        hash.finalize().into()
    }

    #[test]
    fn a_replaced_file_changes_its_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.dll");
        std::fs::write(&path, b"one").unwrap();
        let before = of(&path);
        assert_eq!(before, of(&path), "an untouched file keeps its stamp");
        std::fs::write(&path, b"three").unwrap();
        assert_ne!(before, of(&path));
    }
}
