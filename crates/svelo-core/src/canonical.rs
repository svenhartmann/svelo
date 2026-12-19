//! `Path::canonicalize` without the Windows verbatim prefix.
//!
//! On Windows `std` returns `\\?\C:\…`, which then shows up in the UI and in
//! saved settings, and differs from the same path picked in a dialog. Rust's
//! own file APIs add the prefix again for long paths, so stripping it is safe.
use std::io;
use std::path::{Path, PathBuf};

/// Use [`CanonicalPath::canonical`] instead of `canonicalize` (clippy
/// `disallowed-methods` enforces it).
pub trait CanonicalPath {
    /// The absolute path with symlinks resolved; `C:\…` instead of `\\?\C:\…`
    /// and `\\server\share` instead of `\\?\UNC\server\share` on Windows.
    fn canonical(&self) -> io::Result<PathBuf>;
}

impl CanonicalPath for Path {
    #[allow(clippy::disallowed_methods)]
    fn canonical(&self) -> io::Result<PathBuf> {
        self.canonicalize().map(strip_verbatim)
    }
}

/// Drop `\\?\` from drive paths and `\\?\UNC\` from share paths.
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return strip_verbatim_wide(path);
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// [`strip_verbatim`] for a path that is not valid Unicode, on its UTF-16
/// units, so it still lies below a stripped root.
#[cfg(windows)]
fn strip_verbatim_wide(path: PathBuf) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    if let Some(rest) = wide.strip_prefix(units(r"\\?\UNC\").as_slice()) {
        return PathBuf::from(OsString::from_wide(&[units(r"\\"), rest.to_vec()].concat()));
    }
    match wide.strip_prefix(units(r"\\?\").as_slice()) {
        Some(rest) if rest.get(1) == Some(&u16::from(b':')) => {
            PathBuf::from(OsString::from_wide(rest))
        }
        _ => path,
    }
}

/// Other platforms have no verbatim prefix.
#[cfg(not(windows))]
fn strip_verbatim_wide(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_drive_and_unc_prefixes_only() {
        let s = |p: &str| strip_verbatim(PathBuf::from(p));
        assert_eq!(s(r"\\?\C:\work\shop"), PathBuf::from(r"C:\work\shop"));
        assert_eq!(s(r"\\?\UNC\srv\share\a"), PathBuf::from(r"\\srv\share\a"));
        // Lookalikes stay: a volume GUID path and ordinary paths.
        assert_eq!(s(r"\\?\Volume{1}\a"), PathBuf::from(r"\\?\Volume{1}\a"));
        assert_eq!(s("/work/shop"), PathBuf::from("/work/shop"));
    }

    /// A path that is not valid Unicode loses its prefix too, so it still
    /// lies below a stripped root.
    #[cfg(windows)]
    #[test]
    fn a_non_unicode_path_loses_the_prefix_too() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let mut wide: Vec<u16> = std::ffi::OsStr::new(r"\\?\C:\w\").encode_wide().collect();
        wide.push(0xD800); // a lone surrogate: not valid UTF-16
        let stripped = strip_verbatim(PathBuf::from(std::ffi::OsString::from_wide(&wide)));
        assert!(stripped.starts_with(r"C:\w"), "{}", stripped.display());
    }

    #[test]
    fn canonical_has_no_verbatim_prefix() {
        let dir = std::env::temp_dir().canonical().unwrap();
        assert!(dir.is_absolute());
        assert!(!dir.to_string_lossy().starts_with(r"\\?\"));
    }
}
