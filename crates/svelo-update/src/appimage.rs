//! Linux: replaces the running AppImage file (the `APPIMAGE` path) in place,
//! and shared atomic file-staging helpers used by portable and CLI updates.
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Writes `image` beside `installed` using a unique `create_new` file (never
/// following symlinks), marks it executable and renames it over `installed`.
pub(crate) fn replace(installed: &Path, image: &[u8]) -> io::Result<()> {
    let staged = staged_path(installed);
    let result =
        write_executable(&staged, image).and_then(|()| std::fs::rename(&staged, installed));
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

pub(crate) fn staged_path(installed: &Path) -> PathBuf {
    let name = installed.file_name().unwrap_or_default().to_string_lossy();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    installed.with_file_name(format!(".{name}.new.{}.{:x}", std::process::id(), nanos))
}

pub(crate) fn write_executable(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o700);
    }
    let mut file = opts.open(path)?;
    file.write_all(data)?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Moves an existing `exe` to `<exe>.old` (if present) and renames `staged`
/// into its place, restoring `<exe>.old` if the second rename fails.
pub(crate) fn replace_staged(exe: &Path, staged: &Path) -> io::Result<()> {
    let old = old_path(exe);
    let _ = std::fs::remove_file(&old);
    let had_existing = std::fs::symlink_metadata(exe).is_ok();
    if had_existing {
        std::fs::rename(exe, &old)?;
    }
    std::fs::rename(staged, exe).inspect_err(|_| {
        if had_existing {
            let _ = std::fs::rename(&old, exe);
        }
    })
}

/// Removes the `<exe>.old` file an earlier Windows in-place update moved aside.
pub(crate) fn remove_replaced(exe: &Path) {
    let _ = std::fs::remove_file(old_path(exe));
}

fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_owned();
    name.push(".old");
    exe.with_file_name(name)
}
