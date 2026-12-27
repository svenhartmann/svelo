//! `svelo update` against a local stand-in for the GitHub releases API:
//! a copy of the CLI replaces itself (and any installed desktop app) only
//! after all checksums verify.
#![cfg(unix)]

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;

const NEW_BINARY: &[u8] = b"#!/bin/sh\necho svelo-from-release\n";
const NEW_DESKTOP: &[u8] = b"#!/bin/sh\necho desktop-from-release\n";

fn hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A release archive laid out like `scripts/release/release_artifacts.py` packs it.
fn archive(version: &str) -> (String, Vec<u8>) {
    let target = svelo_update::binary::archive_target(svelo_update::release::TARGET);
    let stem = format!("svelo-{version}-{target}");
    let info = format!(
        "{{\"version\": \"{version}\", \"target\": \"{target}\", \"binary_sha256\": \"{}\"}}\n",
        hex(NEW_BINARY)
    );
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (name, data, mode) in [
        ("README.md", b"readme".as_slice(), 0o644),
        ("svelo", NEW_BINARY, 0o755),
        ("release-info.json", info.as_bytes(), 0o644),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{stem}/{name}"), data)
            .unwrap();
    }
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    (format!("{stem}.tar.gz"), bytes)
}

/// Serves `/repos/svenhartmann/svelo/releases/latest` and the assets it lists.
fn serve(tag: &str, corrupt_sums: bool) -> String {
    serve_with_desktop(tag, corrupt_sums, None)
}

fn serve_with_desktop(
    tag: &str,
    corrupt_sums: bool,
    desktop: Option<(String, Vec<u8>, bool)>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (name, bytes) = archive(tag.trim_start_matches('v'));
    let digest = if corrupt_sums {
        "0".repeat(64)
    } else {
        hex(&bytes)
    };
    let sums = format!("{digest}  {name}\n");
    let mut assets = vec![
        format!("{{\"name\": \"{name}\", \"browser_download_url\": \"{base}/download/{name}\"}}"),
        format!(
            "{{\"name\": \"SHA256SUMS\", \"browser_download_url\": \"{base}/download/SHA256SUMS\"}}"
        ),
    ];
    let mut routes: HashMap<String, Vec<u8>> = HashMap::from([
        ("/download/SHA256SUMS".to_string(), sums.into_bytes()),
        (format!("/download/{name}"), bytes),
    ]);
    if let Some((desk_name, desk_bytes, corrupt_desk)) = desktop {
        let desk_digest = if corrupt_desk {
            "0".repeat(64)
        } else {
            hex(&desk_bytes)
        };
        assets.push(format!(
            "{{\"name\": \"{desk_name}\", \"browser_download_url\": \"{base}/download/{desk_name}\"}}"
        ));
        assets.push(format!(
            "{{\"name\": \"SHA256SUMS-desktop\", \"browser_download_url\": \"{base}/download/SHA256SUMS-desktop\"}}"
        ));
        routes.insert(
            "/download/SHA256SUMS-desktop".to_string(),
            format!("{desk_digest}  {desk_name}\n").into_bytes(),
        );
        routes.insert(format!("/download/{desk_name}"), desk_bytes);
    }
    let latest = format!(
        "{{\"tag_name\": \"{tag}\", \"assets\": [{}]}}",
        assets.join(",")
    );
    routes.insert(
        "/repos/svenhartmann/svelo/releases/latest".to_string(),
        latest.into_bytes(),
    );
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let line = String::from_utf8_lossy(&request);
            let path = line.split_whitespace().nth(1).unwrap_or_default();
            let (status, body): (&str, &[u8]) = match routes.get(path) {
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", b"".as_slice()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    base
}

/// A private copy of the CLI, so the replacement never touches cargo's build.
fn installed_copy(dir: &Path) -> PathBuf {
    let exe = dir.join("svelo");
    std::fs::copy(assert_cmd::cargo::cargo_bin!("svelo"), &exe).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

/// Runs the copied CLI isolated from the host machine's real install directories.
fn update(exe: &Path, api: &str, args: &[&str]) -> Output {
    let dir = exe.parent().unwrap();
    Command::new(exe)
        .arg("update")
        .args(args)
        .env("SVELO_UPDATE_API", api)
        .env("SVELO_INSTALL_DIR", dir)
        .env("SVELO_APP_DIR", dir)
        .output()
        .unwrap()
}

#[test]
fn latest_release_equal_to_current_version_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let before = std::fs::read(&exe).unwrap();
    let api = serve(&format!("v{}", env!("CARGO_PKG_VERSION")), false);
    let out = update(&exe, &api, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("up to date"));
    assert_eq!(std::fs::read(&exe).unwrap(), before);
}

#[test]
fn check_reports_newer_release_without_replacing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let before = std::fs::read(&exe).unwrap();
    let api = serve("v99.0.0", false);
    let out = update(&exe, &api, &["--check", "--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["current"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["latest"], "99.0.0");
    assert_eq!(value["update_available"], true);
    assert_eq!(value["updated"], false);
    assert_eq!(value["desktop_updated"], false);
    assert_eq!(std::fs::read(&exe).unwrap(), before);
}

#[test]
fn newer_release_replaces_the_running_binary_after_checksums_verify() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let api = serve("v99.0.0", false);
    let out = update(&exe, &api, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("99.0.0"));
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "svelo-from-release",
        "the replaced file must be the released, executable binary"
    );
}

#[test]
fn checksum_mismatch_keeps_the_installed_binary() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let before = std::fs::read(&exe).unwrap();
    let api = serve("v99.0.0", true);
    let out = update(&exe, &api, &[]);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("checksum"));
    assert_eq!(std::fs::read(&exe).unwrap(), before);
}

#[cfg(target_os = "linux")]
#[test]
fn newer_release_updates_installed_linux_desktop_appimage_alongside_cli() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let desktop = dir.path().join("svelo-desktop");
    std::fs::write(&desktop, b"old desktop").unwrap();
    std::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o755)).unwrap();

    let desk_target = svelo_update::desktop::desktop_target(svelo_update::release::TARGET);
    let desk_name = svelo_update::desktop::package_name("99.0.0", &desk_target).unwrap();
    let api = serve_with_desktop(
        "v99.0.0",
        false,
        Some((desk_name, NEW_DESKTOP.to_vec(), false)),
    );

    let out = update(&exe, &api, &["--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["updated"], true);
    assert_eq!(value["desktop_updated"], true);
    assert_eq!(std::fs::read(&desktop).unwrap(), NEW_DESKTOP);
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "svelo-from-release"
    );
}

#[cfg(target_os = "macos")]
fn build_test_dmg(work: &Path) -> Vec<u8> {
    let stage = work.join("dmg-stage");
    let app_exe = stage.join("Svelo.app/Contents/MacOS/svelo-desktop");
    std::fs::create_dir_all(app_exe.parent().unwrap()).unwrap();
    std::fs::write(&app_exe, NEW_DESKTOP).unwrap();
    std::fs::set_permissions(&app_exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dmg = work.join("test.dmg");
    let timeout = std::time::Duration::from_secs(60);
    for attempt in 0..3 {
        let mut child = Command::new("hdiutil")
            .args([
                "create",
                "-volname",
                "SveloTest",
                "-srcfolder",
                stage.to_str().unwrap(),
                "-fs",
                "HFS+",
                "-format",
                "UDZO",
                "-ov",
                dmg.to_str().unwrap(),
            ])
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        if status.is_some_and(|s| s.success()) {
            return std::fs::read(&dmg).unwrap();
        }
        if attempt == 2 {
            panic!("hdiutil create failed or timed out after {timeout:?}");
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    unreachable!()
}

#[cfg(target_os = "macos")]
#[test]
fn newer_release_updates_installed_macos_app_bundle_alongside_cli() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let installed_exe = dir.path().join("Svelo.app/Contents/MacOS/svelo-desktop");
    std::fs::create_dir_all(installed_exe.parent().unwrap()).unwrap();
    std::fs::write(&installed_exe, b"old desktop").unwrap();
    std::fs::set_permissions(&installed_exe, std::fs::Permissions::from_mode(0o755)).unwrap();

    let dmg_work = tempfile::tempdir().unwrap();
    let dmg_bytes = build_test_dmg(dmg_work.path());
    let desk_name =
        svelo_update::desktop::package_name("99.0.0", svelo_update::release::TARGET).unwrap();
    let api = serve_with_desktop("v99.0.0", false, Some((desk_name, dmg_bytes, false)));

    let out = update(&exe, &api, &["--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["updated"], true);
    assert_eq!(value["desktop_updated"], true);
    assert_eq!(std::fs::read(&installed_exe).unwrap(), NEW_DESKTOP);
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "svelo-from-release"
    );
}

#[test]
fn desktop_checksum_mismatch_keeps_both_cli_and_desktop_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed_copy(dir.path());
    let before_cli = std::fs::read(&exe).unwrap();
    let desktop_file = if cfg!(target_os = "macos") {
        let p = dir.path().join("Svelo.app/Contents/MacOS/svelo-desktop");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        p
    } else {
        dir.path().join("svelo-desktop")
    };
    std::fs::write(&desktop_file, b"old desktop").unwrap();

    let desk_target = svelo_update::desktop::desktop_target(svelo_update::release::TARGET);
    let desk_name = svelo_update::desktop::package_name("99.0.0", &desk_target).unwrap();
    let api = serve_with_desktop(
        "v99.0.0",
        false,
        Some((desk_name, NEW_DESKTOP.to_vec(), true)),
    );

    let out = update(&exe, &api, &[]);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("checksum"));
    assert_eq!(std::fs::read(&exe).unwrap(), before_cli);
    assert_eq!(std::fs::read(&desktop_file).unwrap(), b"old desktop");
}
