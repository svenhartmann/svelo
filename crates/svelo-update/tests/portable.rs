//! `desktop::install` of the Windows portable ZIP (what `install.ps1` puts
//! into `%LOCALAPPDATA%\Programs\svelo`): the executable is replaced in
//! place, not an MSI installed somewhere else. Runs on every platform: it is
//! a ZIP read and two renames.

use std::io::Write;
use std::path::Path;

use svelo_update::checksum::sha256_hex;
use svelo_update::desktop::{self, How, Installed, Update};

const PACKAGE: &str = "Svelo-0.9.0-x86_64-pc-windows-msvc-portable.zip";

fn zip_with(entry: &str, data: &[u8]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    out.start_file(entry, zip::write::SimpleFileOptions::default())
        .unwrap();
    out.write_all(data).unwrap();
    out.finish().unwrap().into_inner()
}

fn update(data: &[u8]) -> Update {
    Update {
        version: "0.9.0".into(),
        package: PACKAGE.into(),
        url: "http://127.0.0.1:9/unused".into(),
        sha256: sha256_hex(data),
        page: "https://example.invalid/v0.9.0".into(),
    }
}

fn installed_exe(dir: &Path) -> std::path::PathBuf {
    let exe = dir.join("svelo-desktop.exe");
    std::fs::write(&exe, b"old").unwrap();
    exe
}

#[test]
fn a_portable_app_updates_from_the_portable_zip() {
    assert_eq!(
        How::Portable { exe: "x".into() }.package_target("x86_64-pc-windows-msvc"),
        "x86_64-pc-windows-msvc-portable"
    );
    assert_eq!(
        How::Unsupported.package_target("x86_64-pc-windows-msvc"),
        "x86_64-pc-windows-msvc"
    );
    assert_eq!(
        desktop::package_name("0.9.0", "x86_64-pc-windows-msvc-portable").unwrap(),
        PACKAGE
    );
}

#[test]
fn the_portable_executable_is_replaced_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_exe(dir.path());
    let zip = zip_with(
        "Svelo-0.9.0-x86_64-pc-windows-msvc-portable/svelo-desktop.exe",
        b"new",
    );
    let how = How::Portable { exe: exe.clone() };
    let result = desktop::install(&zip, &update(&zip), &how).unwrap();
    assert_eq!(result, Installed::Replaced { path: exe.clone() });
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    desktop::remove_replaced(&exe);
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "only the new executable remains");
}

/// An executable under another folder name in the ZIP is not the app.
#[test]
fn a_lookalike_entry_leaves_the_app_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_exe(dir.path());
    let zip = zip_with("other/svelo-desktop.exe", b"evil");
    let how = How::Portable { exe: exe.clone() };
    assert!(desktop::install(&zip, &update(&zip), &how).is_err());
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
    let mismatch = update(b"something else");
    assert!(desktop::install(&zip, &mismatch, &how).is_err());
    assert_eq!(std::fs::read(&exe).unwrap(), b"old");
}
