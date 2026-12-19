//! Reading repository files without following symlinks (shared by the flow readers).
use std::path::Path;

/// Open a regular file below `root` without following any symlink component.
/// Returns the opened handle together with its byte length from a single `fstat`.
fn open_repo_file(root: &Path, relative: &Path) -> std::io::Result<(std::fs::File, u64)> {
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut parent = openat(rustix::fs::CWD, root, flags, Mode::empty())?;
        for component in relative.parent().unwrap_or(Path::new("")).components() {
            parent = openat(
                &parent,
                Path::new(component.as_os_str()),
                flags | OFlags::NOFOLLOW,
                Mode::empty(),
            )?;
        }
        std::fs::File::from(openat(
            &parent,
            Path::new(
                relative
                    .file_name()
                    .ok_or(std::io::ErrorKind::InvalidInput)?,
            ),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = {
        let mut path = root.to_path_buf();
        for component in relative.components() {
            path.push(component);
            if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
                return Err(std::io::Error::other(
                    "symlinks in repository paths are not followed",
                ));
            }
        }
        std::fs::File::open(path)?
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other(
            "repository file is not a regular file",
        ));
    }
    Ok((file, meta.len()))
}

/// Read repository state without following any component below the chosen root.
pub fn read_repo_file(root: &Path, relative: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    if let Some(cached) = crate::walk_session::get_file(root, relative) {
        if cached.len() as u64 > limit {
            return Err(std::io::Error::other(
                "repository file exceeds its size limit",
            ));
        }
        return Ok(cached.to_vec());
    }
    let (file, len) = open_repo_file(root, relative)?;
    if len > limit {
        return Err(std::io::Error::other(
            "repository file exceeds its size limit",
        ));
    }
    let mut bytes = Vec::with_capacity(len.min(limit) as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(
            "repository file exceeds its size limit",
        ));
    }
    crate::walk_session::put_file(root, relative, &bytes);
    Ok(bytes)
}

/// Read up to `limit` bytes of a regular file below `root` without following symlinks.
/// Returns `(bytes, complete)` where `complete` is `false` when the file is larger than `limit`.
pub fn read_repo_prefix(
    root: &Path,
    relative: &Path,
    limit: u64,
) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::Read;
    if let Some(cached) = crate::walk_session::get_file(root, relative) {
        let cap = limit as usize;
        return if cached.len() > cap {
            Ok((cached[..cap].to_vec(), false))
        } else {
            Ok((cached.to_vec(), true))
        };
    }
    let (file, len) = open_repo_file(root, relative)?;
    let mut bytes = Vec::with_capacity(len.min(limit) as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    let complete = bytes.len() as u64 <= limit;
    if !complete {
        bytes.truncate(limit as usize);
    }
    Ok((bytes, complete))
}
