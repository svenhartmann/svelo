//! Windows: replaces a portable `svelo-desktop.exe` (`install.ps1`, the
//! portable ZIP) in place. Windows lets a running executable be renamed but
//! not overwritten: the old file moves to `<exe>.old`, the new one takes its
//! name, and the next start removes the old one (`appimage::remove_replaced`).
use std::io;
use std::path::Path;

use crate::appimage::{replace_staged, staged_path, write_executable};
use crate::http::MAX_DOWNLOAD;

/// Takes `<package stem>/svelo-desktop.exe` from the verified `zip` and
/// puts it in place of `exe`; `false` when the folder is not writable.
pub(crate) fn install(exe: &Path, package: &str, zip: &[u8]) -> Result<bool, String> {
    let stem = package
        .strip_suffix(".zip")
        .ok_or_else(|| format!("{package} is not a portable package"))?;
    let entry = format!("{stem}/svelo-desktop.exe");
    let binary = crate::binary::unpack(zip, true, &[(entry, MAX_DOWNLOAD)])?
        .pop()
        .expect("one file");
    match replace(exe, &binary) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(false),
        Err(e) => Err(format!("cannot replace {}: {e}", exe.display())),
    }
}

fn replace(exe: &Path, binary: &[u8]) -> io::Result<()> {
    let staged = staged_path(exe);
    let result = write_executable(&staged, binary).and_then(|()| replace_staged(exe, &staged));
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}
