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
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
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
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    let complete = bytes.len() as u64 <= limit;
    if !complete {
        bytes.truncate(limit as usize);
    }
    Ok((bytes, complete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_test_support::test_clock::fastest_pair;

    #[test]
    fn reads_regular_nested_empty_and_binary_repo_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("a/b")).expect("mkdir");
        std::fs::write(dir.path().join("root.txt"), b"hello").expect("write");
        std::fs::write(dir.path().join("a/b/bin.dat"), [0x00, 0xFF, 0x7F]).expect("write");
        std::fs::write(dir.path().join("empty.txt"), b"").expect("write");

        assert_eq!(
            read_repo_file(dir.path(), Path::new("root.txt"), 64).unwrap(),
            b"hello"
        );
        assert_eq!(
            read_repo_file(dir.path(), Path::new("a/b/bin.dat"), 64).unwrap(),
            vec![0x00, 0xFF, 0x7F]
        );
        assert_eq!(
            read_repo_file(dir.path(), Path::new("empty.txt"), 0).unwrap(),
            b""
        );

        let missing = read_repo_file(dir.path(), Path::new("missing.txt"), 64).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);

        let is_dir = read_repo_file(dir.path(), Path::new("a"), 64);
        assert!(is_dir.is_err(), "directories must not be read as files");
    }

    #[test]
    fn enforces_exact_size_limits_for_read_and_prefix() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("ten.bin"), b"0123456789").expect("write");
        std::fs::write(dir.path().join("empty.bin"), b"").expect("write");

        assert_eq!(
            read_repo_file(dir.path(), Path::new("ten.bin"), 10).unwrap(),
            b"0123456789"
        );
        let err = read_repo_file(dir.path(), Path::new("ten.bin"), 9).unwrap_err();
        assert!(err.to_string().contains("size limit"), "{err}");
        assert!(read_repo_file(dir.path(), Path::new("ten.bin"), 0).is_err());

        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("ten.bin"), 12).unwrap(),
            (b"0123456789".to_vec(), true)
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("ten.bin"), 10).unwrap(),
            (b"0123456789".to_vec(), true)
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("ten.bin"), 4).unwrap(),
            (b"0123".to_vec(), false)
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("ten.bin"), 0).unwrap(),
            (Vec::new(), false)
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("empty.bin"), 0).unwrap(),
            (Vec::new(), true)
        );
    }

    #[test]
    fn rejects_path_traversal_absolute_curdir_and_empty_paths() {
        let outer = tempfile::tempdir().expect("tempdir");
        let root = outer.path().join("repo");
        std::fs::create_dir_all(root.join("sub")).expect("mkdir");
        std::fs::write(outer.path().join("secret.txt"), b"TOPSECRET").expect("write");
        std::fs::write(root.join("ok.txt"), b"ok").expect("write");

        let bad_paths = [
            "../secret.txt",
            "sub/../../secret.txt",
            "sub/../ok.txt",
            "./ok.txt",
            ".",
            "..",
            "",
            "/etc/hosts",
        ];
        for bad in bad_paths {
            let err_file = read_repo_file(&root, Path::new(bad), 1024).unwrap_err();
            assert_eq!(err_file.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
            let err_pref = read_repo_prefix(&root, Path::new(bad), 1024).unwrap_err();
            assert_eq!(err_pref.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn uses_walk_session_cache_and_still_enforces_limits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("data.txt");
        std::fs::write(&file, b"abcdefghij").expect("write");

        let session = crate::walk_session::enter();
        assert_eq!(
            read_repo_file(dir.path(), Path::new("data.txt"), 32).unwrap(),
            b"abcdefghij"
        );
        // Mutate on disk; cached content should still be returned inside the session.
        std::fs::write(&file, b"CHANGED").expect("overwrite");
        assert_eq!(
            read_repo_file(dir.path(), Path::new("data.txt"), 10).unwrap(),
            b"abcdefghij"
        );
        assert!(read_repo_file(dir.path(), Path::new("data.txt"), 5).is_err());
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("data.txt"), 4).unwrap(),
            (b"abcd".to_vec(), false)
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("data.txt"), 10).unwrap(),
            (b"abcdefghij".to_vec(), true)
        );

        drop(session);
        assert_eq!(
            read_repo_file(dir.path(), Path::new("data.txt"), 32).unwrap(),
            b"CHANGED"
        );
    }

    #[test]
    fn u64_max_limit_does_not_overflow() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("ok.txt"), b"hello").expect("write");
        assert_eq!(
            read_repo_file(dir.path(), Path::new("ok.txt"), u64::MAX).unwrap(),
            b"hello"
        );
        assert_eq!(
            read_repo_prefix(dir.path(), Path::new("ok.txt"), u64::MAX).unwrap(),
            (b"hello".to_vec(), true)
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_escaping_internal_and_directory_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(root.join("real_dir")).expect("mkdir");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::fs::write(outside.join("secret.txt"), b"SECRET").expect("write");
        std::fs::write(root.join("real.txt"), b"ok").expect("write");
        std::fs::write(root.join("real_dir/f.txt"), b"nested").expect("write");

        symlink(outside.join("secret.txt"), root.join("escape.txt")).expect("symlink");
        symlink(&outside, root.join("escape_dir")).expect("symlink");
        symlink(root.join("real.txt"), root.join("internal.txt")).expect("symlink");
        symlink(root.join("real_dir"), root.join("dir_link")).expect("symlink");
        symlink(outside.join("missing"), root.join("dangling.txt")).expect("symlink");
        symlink(&root, dir.path().join("root_link")).expect("symlink");

        for rel in [
            "escape.txt",
            "escape_dir/secret.txt",
            "internal.txt",
            "dir_link/f.txt",
            "dangling.txt",
        ] {
            assert!(
                read_repo_file(&root, Path::new(rel), 1024).is_err(),
                "{rel}"
            );
            assert!(
                read_repo_prefix(&root, Path::new(rel), 1024).is_err(),
                "{rel}"
            );
        }

        // A symlinked root itself still reads regular files below it, not symlinks below it.
        let linked_root = dir.path().join("root_link");
        assert_eq!(
            read_repo_file(&linked_root, Path::new("real.txt"), 1024).unwrap(),
            b"ok"
        );
        assert!(read_repo_file(&linked_root, Path::new("escape.txt"), 1024).is_err());
    }

    #[test]
    fn read_repo_file_scales_linearly_with_file_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let small = vec![b'x'; 32 * 1024];
        let large = vec![b'x'; 128 * 1024];
        std::fs::write(dir.path().join("small.bin"), &small).expect("write");
        std::fs::write(dir.path().join("large.bin"), &large).expect("write");

        let (t_small, t_large) = fastest_pair(
            3,
            || {
                let bytes = read_repo_file(dir.path(), Path::new("small.bin"), 256 * 1024).unwrap();
                std::hint::black_box(bytes.len());
            },
            || {
                let bytes = read_repo_file(dir.path(), Path::new("large.bin"), 256 * 1024).unwrap();
                std::hint::black_box(bytes.len());
            },
        );
        let ratio = t_large / t_small;
        assert!(
            ratio < 8.0,
            "expected linear file-read scaling, got ratio {ratio:.2}"
        );
    }
}
