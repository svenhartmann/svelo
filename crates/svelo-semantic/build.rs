//! Hash this crate's sources into `SVELO_SEMANTIC_BUILD` so the disk call
//! cache shares entries across CLI, MCP and Desktop built from the same
//! sources, while invalidating immediately when any analyzer or helper changes
//! under the same crate version.
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let src = Path::new("src");
    let mut files = Vec::new();
    collect(src, &mut files);
    files.sort();
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let rel = path.strip_prefix(src).unwrap_or(&path);
        mix(&mut h1, &mut h2, rel.to_string_lossy().as_bytes());
        mix(&mut h1, &mut h2, &[0]);
        if let Ok(bytes) = fs::read(&path) {
            mix(&mut h1, &mut h2, &bytes);
        }
        mix(&mut h1, &mut h2, &[0xff]);
    }
    println!("cargo:rustc-env=SVELO_SEMANTIC_BUILD={h1:016x}{h2:016x}");
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn mix(h1: &mut u64, h2: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h1 = (*h1 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        *h2 = (*h2 ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}
