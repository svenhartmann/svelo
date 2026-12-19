//! Windows: saves the installer so the app can start `msiexec` right before
//! it quits. The MSI's fixed UpgradeCode and MajorUpgrade make Windows
//! Installer replace the installed version.
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// Writes `msi` as `temp_dir/name` (rejecting path traversal and pre-existing
/// symlinks via `create_new`) and returns that path.
pub(crate) fn save(temp_dir: &Path, name: &str, msi: &[u8]) -> io::Result<PathBuf> {
    let mut components = Path::new(name).components();
    if !matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid installer filename",
        ));
    }
    let path = temp_dir.join(name);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        let _ = std::fs::remove_file(&path);
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(msi)?;
    Ok(path)
}

/// `msiexec /i <msi> /passive`: progress bar only, no questions.
/// Prefers `%SystemRoot%\System32\msiexec.exe` on Windows to avoid PATH hijacking.
pub(crate) fn command(msi: &Path) -> (OsString, Vec<OsString>) {
    let program = std::env::var_os("SystemRoot")
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("msiexec.exe")
                .into_os_string()
        })
        .unwrap_or_else(|| "msiexec".into());
    (
        program,
        vec!["/i".into(), msi.as_os_str().to_owned(), "/passive".into()],
    )
}
