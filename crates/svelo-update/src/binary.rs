//! The CLI's self-update: the archive layout and checksum files are the ones
//! `scripts/release/release_artifacts.py` produces. The archive is checked
//! against `SHA256SUMS` and the binary against `release-info.json` before the
//! running executable is replaced.
use std::ffi::OsString;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::appimage;
use crate::checksum::sha256_hex;
use crate::http::{self, MAX_DOWNLOAD, MAX_METADATA};
use crate::release::{self, Release};

const SUMS: &str = "SHA256SUMS";

/// A release's CLI archive asset and its expected digest from `SHA256SUMS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub version: String,
    pub target: String,
    pub archive: String,
    pub url: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub latest: String,
    pub update_available: bool,
    pub updated: bool,
    pub desktop_updated: bool,
    /// Optional installer command to launch after the CLI update (Windows MSI).
    pub desktop_installer: Option<(OsString, Vec<OsString>)>,
}

/// A verified CLI binary staged next to its target path; removed on drop unless
/// committed.
pub struct Staged {
    staged: PathBuf,
    target: PathBuf,
    committed: bool,
}

impl Staged {
    /// Replaces `target` with the staged file (atomically on Unix; via `.old`
    /// rename on Windows so a running binary can be swapped).
    pub fn commit(mut self) -> Result<(), String> {
        #[cfg(windows)]
        let result = appimage::replace_staged(&self.target, &self.staged);
        #[cfg(not(windows))]
        let result = std::fs::rename(&self.staged, &self.target);
        result.map_err(|e| format!("cannot replace {}: {e}", self.target.display()))?;
        self.committed = true;
        Ok(())
    }

    pub(crate) fn replace_running(mut self) -> Result<(), String> {
        let result = self_replace::self_replace(&self.staged)
            .map_err(|e| format!("cannot replace {}: {e}", self.target.display()));
        let _ = std::fs::remove_file(&self.staged);
        self.committed = true;
        result
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.staged);
        }
    }
}

/// Looks up the latest release at `api`; unless `check` is set or `current` is
/// already up to date, installs its CLI archive over the running executable.
pub fn update(api: &str, target: &str, current: &str, check: bool) -> Result<Outcome, String> {
    let release = release::latest(api)?;
    let newer = release.is_newer_than(current)?;
    let latest = release.version.clone();
    if check || !newer {
        return Ok(Outcome {
            latest,
            update_available: newer,
            updated: false,
            desktop_updated: false,
            desktop_installer: None,
        });
    }
    let current_exe = std::env::current_exe().map_err(|e| format!("cannot locate svelo: {e}"))?;
    let binary = download_and_verify(&package_from(&release, target)?)?;
    stage_at(&current_exe, &binary)?.replace_running()?;
    Ok(Outcome {
        latest,
        update_available: true,
        updated: true,
        desktop_updated: false,
        desktop_installer: None,
    })
}

/// The target whose archive a build for `target` installs. Releases ship
/// Linux only as static musl binaries, which also run on glibc systems, so a
/// `cargo install` build (`…-linux-gnu`) updates from those.
pub fn archive_target(target: &str) -> String {
    match target.strip_suffix("-linux-gnu") {
        Some(arch) => format!("{arch}-linux-musl"),
        None => target.to_string(),
    }
}

/// Resolves the CLI archive asset and its expected SHA-256 from `release`.
pub fn package_from(release: &Release, target: &str) -> Result<Package, String> {
    let target = archive_target(target);
    let windows = target.contains("windows");
    let latest = release.version.as_str();
    let archive = format!(
        "svelo-{latest}-{target}{}",
        if windows { ".zip" } else { ".tar.gz" }
    );
    Ok(Package {
        url: release.asset_url(&archive)?,
        sha256: release.expected_sha256(SUMS, &archive)?,
        version: release.version.clone(),
        target,
        archive,
    })
}

/// Downloads `pkg`, verifies its archive digest and `release-info.json`, and
/// returns the verified CLI executable bytes.
pub fn download_and_verify(pkg: &Package) -> Result<Vec<u8>, String> {
    let archive = http::download(&pkg.url, MAX_DOWNLOAD)?;
    extract_verified(&archive, pkg)
}

/// Verifies `archive` against `pkg.sha256` and `release-info.json`, returning
/// the CLI executable bytes.
pub fn extract_verified(archive: &[u8], pkg: &Package) -> Result<Vec<u8>, String> {
    if sha256_hex(archive) != pkg.sha256 {
        return Err(format!("archive checksum mismatch for {}", pkg.archive));
    }
    let windows = pkg.target.contains("windows");
    let stem = format!("svelo-{}-{}", pkg.version, pkg.target);
    let binary_name = if windows { "svelo.exe" } else { "svelo" };
    let mut files = unpack(
        archive,
        windows,
        &[
            (format!("{stem}/{binary_name}"), MAX_DOWNLOAD),
            (format!("{stem}/release-info.json"), MAX_METADATA),
        ],
    )?;
    let info: Value = serde_json::from_slice(&files.pop().expect("two files"))
        .map_err(|e| format!("unreadable release-info.json: {e}"))?;
    let binary = files.pop().expect("two files");
    if info["target"] != pkg.target || info["version"] != pkg.version {
        return Err("release-info.json does not match the requested target and version".into());
    }
    if info["binary_sha256"] != sha256_hex(&binary).as_str() {
        return Err("binary checksum mismatch against release-info.json".into());
    }
    Ok(binary)
}

/// Stages `binary` next to `target` (creating parent directories if needed)
/// using a unique `create_new` file that never follows pre-existing symlinks.
pub fn stage_at(target: &Path, binary: &[u8]) -> Result<Staged, String> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staged = target.with_file_name(format!(
        ".{}.new.{}.{:x}",
        target.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        nanos
    ));
    stage(&staged, binary)?;
    Ok(Staged {
        staged,
        target: target.to_path_buf(),
        committed: false,
    })
}

/// Installs `binary` at `target` atomically, creating parent directories if needed.
pub fn install_at(target: &Path, binary: &[u8]) -> Result<(), String> {
    stage_at(target, binary)?.commit()
}

/// Removes `<target>.old` left by an earlier Windows in-place CLI update.
pub fn remove_replaced(target: &Path) {
    appimage::remove_replaced(target);
}

/// Reads exactly the `wanted` regular files, in order, from memory with per-entry
/// decompression caps; nothing from the archive is extracted onto the filesystem.
pub(crate) fn unpack(
    archive: &[u8],
    zip: bool,
    wanted: &[(String, u64)],
) -> Result<Vec<Vec<u8>>, String> {
    let found = if zip {
        unpack_zip(archive, wanted)?
    } else {
        unpack_tar_gz(archive, wanted)?
    };
    found
        .into_iter()
        .zip(wanted)
        .map(|(data, (name, _))| data.ok_or_else(|| format!("release archive lacks {name}")))
        .collect()
}

fn bad(e: &dyn std::fmt::Display) -> String {
    format!("unreadable release archive: {e}")
}

fn read_bounded_entry(mut reader: impl Read, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    reader
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| bad(&e))?;
    if data.len() as u64 > limit {
        return Err(format!(
            "{name} exceeds the {limit}-byte decompressed limit"
        ));
    }
    Ok(data)
}

fn unpack_zip(archive: &[u8], wanted: &[(String, u64)]) -> Result<Vec<Option<Vec<u8>>>, String> {
    let mut bundle = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| bad(&e))?;
    let mut found = Vec::with_capacity(wanted.len());
    for (name, limit) in wanted {
        let file = bundle.by_name(name).map_err(|e| bad(&e))?;
        if !file.is_file() {
            return Err(format!("{name} is not a regular file"));
        }
        let data = read_bounded_entry(file, name, *limit)?;
        found.push(Some(data));
    }
    Ok(found)
}

fn unpack_tar_gz(archive: &[u8], wanted: &[(String, u64)]) -> Result<Vec<Option<Vec<u8>>>, String> {
    let mut found: Vec<Option<Vec<u8>>> = vec![None; wanted.len()];
    let mut bundle = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in bundle.entries().map_err(|e| bad(&e))? {
        let entry = entry.map_err(|e| bad(&e))?;
        let path = entry
            .path()
            .map_err(|e| bad(&e))?
            .to_string_lossy()
            .into_owned();
        let Some(index) = wanted.iter().position(|(w, _)| *w == path) else {
            continue;
        };
        if !entry.header().entry_type().is_file() {
            return Err(format!("{path} is not a regular file"));
        }
        let data = read_bounded_entry(entry, &path, wanted[index].1)?;
        found[index] = Some(data);
    }
    Ok(found)
}

fn stage(path: &Path, binary: &[u8]) -> Result<(), String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o700);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    file.write_all(binary)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot mark {} executable: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::archive_target;

    #[test]
    fn a_glibc_build_updates_from_the_static_musl_archive() {
        assert_eq!(
            archive_target("x86_64-unknown-linux-gnu"),
            "x86_64-unknown-linux-musl"
        );
        assert_eq!(
            archive_target("aarch64-unknown-linux-gnu"),
            "aarch64-unknown-linux-musl"
        );
        assert_eq!(
            archive_target("aarch64-apple-darwin"),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            archive_target("x86_64-pc-windows-msvc"),
            "x86_64-pc-windows-msvc"
        );
    }
}
