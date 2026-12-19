//! The blocking parts of an update, run on worker threads: the check, the
//! download and install (desktop package + CLI binary), and starting a program
//! when the app quits.

use std::cell::RefCell;
use std::path::Path;

use svelo_update::binary;
use svelo_update::companion;
use svelo_update::desktop::{self, How, Installed};
use svelo_update::sync::{self, Bundle};
use svelo_update::{http, release};

use super::notice::Launch;

/// The running app's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The latest release's desktop package and CLI archive if newer than
/// [`CURRENT`]; `api` as [`release::api_base`].
pub fn check(api: &str) -> Result<Option<Bundle>, String> {
    let target = How::detect().package_target(release::TARGET);
    sync::available_bundle(api, CURRENT, &target, release::TARGET)
}

/// Download `bundle` (desktop package and CLI archive) and install both as
/// `how` says. On any error neither the desktop app nor the CLI is left in a
/// half-updated state.
pub fn download_and_install(bundle: &Bundle, how: &How) -> Result<Installed, String> {
    let cli_target = companion::cli_target(how);
    download_and_install_with_cli(bundle, how, cli_target.as_deref())
}

fn download_and_install_with_cli(
    bundle: &Bundle,
    how: &How,
    cli_target: Option<&Path>,
) -> Result<Installed, String> {
    let desktop_bytes = http::download(&bundle.desktop.url, http::MAX_DOWNLOAD)?;
    desktop::verify(&desktop_bytes, &bundle.desktop)?;
    if !how.can_self_install() {
        return Ok(Installed::Manual {
            page: bundle.desktop.page.clone(),
        });
    }
    let cli_path = cli_target.ok_or_else(|| {
        "CLI update failed: cannot determine install directory (set SVELO_INSTALL_DIR)".to_string()
    })?;
    let cli_bytes =
        binary::download_and_verify(&bundle.cli).map_err(|e| format!("CLI update failed: {e}"))?;
    sync::install_desktop_and_cli(&desktop_bytes, &bundle.desktop, how, &cli_bytes, cli_path)
}

thread_local! {
    /// What [`QuitGuard`] starts when the app quits.
    static ON_QUIT: RefCell<Option<Launch>> = const { RefCell::new(None) };
}

/// Start `launch` when the app quits (replaces an earlier one).
pub fn on_quit(launch: Launch) {
    ON_QUIT.set(Some(launch));
}

/// Held by `main` for the event loop's lifetime: when it ends, the
/// program registered with [`on_quit`] starts (the restarted app, the
/// installer). Nothing starts without one.
pub struct QuitGuard;

impl Drop for QuitGuard {
    fn drop(&mut self) {
        let Some(launch) = ON_QUIT.take() else {
            return;
        };
        if let Err(e) = std::process::Command::new(&launch.program)
            .args(&launch.args)
            .spawn()
        {
            eprintln!(
                "svelo-desktop: cannot start {}: {e}",
                launch.program.to_string_lossy()
            );
        }
    }
}

/// The update crate's local stand-in for the GitHub API (no network).
#[cfg(test)]
#[path = "../../../svelo-update/tests/stub/mod.rs"]
mod stub;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Write;

    use svelo_update::checksum::sha256_hex;

    use super::stub;
    use super::*;

    const PACKAGE: &[u8] = b"new appimage";
    const CLI_BIN: &[u8] = b"#!/bin/sh\necho new-cli\n";

    fn cli_archive(version: &str, target: &str) -> (String, Vec<u8>) {
        let stem = format!("svelo-{version}-{target}");
        let info = format!(
            "{{\"version\": \"{version}\", \"target\": \"{target}\", \"binary_sha256\": \"{}\"}}\n",
            sha256_hex(CLI_BIN)
        );
        if target.contains("windows") {
            let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (name, data) in [
                ("svelo.exe", CLI_BIN),
                ("release-info.json", info.as_bytes()),
            ] {
                out.start_file(
                    format!("{stem}/{name}"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                out.write_all(data).unwrap();
            }
            return (format!("{stem}.zip"), out.finish().unwrap().into_inner());
        }
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (name, data, mode) in [
            ("svelo", CLI_BIN, 0o755),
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

    /// A stub API whose latest release is `tag` with this target's desktop and
    /// CLI packages.
    fn release(tag: &str, desktop_digest: &str, cli_digest: Option<&str>) -> String {
        let version = tag.trim_start_matches('v');
        let target = How::detect().package_target(release::TARGET);
        let name = desktop::package_name(version, &target).expect("a desktop target");
        let cli_target = binary::archive_target(release::TARGET);
        let (cli_name, cli_bytes) = cli_archive(version, &cli_target);
        let cli_digest = cli_digest
            .map(str::to_string)
            .unwrap_or_else(|| sha256_hex(&cli_bytes));
        let desktop_digest = desktop_digest.to_string();
        stub::serve(move |base| {
            HashMap::from([
                (
                    stub::LATEST.to_string(),
                    stub::latest_json(base, tag, &[&name, desktop::SUMS, &cli_name, "SHA256SUMS"]),
                ),
                (format!("/download/{name}"), PACKAGE.to_vec()),
                (
                    "/download/SHA256SUMS-desktop".to_string(),
                    format!("{desktop_digest}  {name}\n").into_bytes(),
                ),
                (format!("/download/{cli_name}"), cli_bytes),
                (
                    "/download/SHA256SUMS".to_string(),
                    format!("{cli_digest}  {cli_name}\n").into_bytes(),
                ),
            ])
        })
    }

    #[test]
    fn check_finds_a_newer_release_and_nothing_for_the_running_version() {
        let api = release("v999.0.0", &sha256_hex(PACKAGE), None);
        let bundle = check(&api).expect("checked").expect("an update");
        assert_eq!(bundle.desktop.version, "999.0.0");
        assert_eq!(bundle.cli.version, "999.0.0");
        let api = release(&format!("v{CURRENT}"), &sha256_hex(PACKAGE), None);
        assert_eq!(check(&api), Ok(None));
    }

    #[test]
    fn check_without_a_server_is_an_error() {
        let api = stub::serve(|_| HashMap::new());
        assert!(check(&api).is_err());
        assert!(check("http://127.0.0.1:1").is_err());
    }

    #[test]
    fn install_replaces_appimage_and_installs_cli_or_falls_back_to_manual() {
        let api = release("v999.0.0", &sha256_hex(PACKAGE), None);
        let bundle = check(&api).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("Svelo.AppImage");
        let cli = dir.path().join("bin").join("svelo");
        std::fs::write(&image, b"old").unwrap();
        let how = How::AppImage(Some(image.clone()));
        assert_eq!(
            download_and_install_with_cli(&bundle, &how, Some(&cli)),
            Ok(Installed::Replaced {
                path: image.clone()
            })
        );
        assert_eq!(std::fs::read(&image).unwrap(), PACKAGE);
        assert_eq!(std::fs::read(&cli).unwrap(), CLI_BIN);

        let cli_msi = dir.path().join("msi-bin").join("svelo");
        let how = How::Msi {
            temp_dir: dir.path().to_path_buf(),
        };
        assert!(matches!(
            download_and_install_with_cli(&bundle, &how, Some(&cli_msi)),
            Ok(Installed::RunBeforeQuit { .. })
        ));
        assert_eq!(std::fs::read(&cli_msi).unwrap(), CLI_BIN);

        let cli_manual = dir.path().join("manual-bin").join("svelo");
        assert_eq!(
            download_and_install_with_cli(&bundle, &How::Unsupported, Some(&cli_manual)),
            Ok(Installed::Manual {
                page: bundle.desktop.page.clone()
            })
        );
        assert!(!cli_manual.exists(), "manual fallback must not install CLI");
    }

    #[test]
    fn a_desktop_or_cli_checksum_mismatch_leaves_both_untouched() {
        let api = release("v999.0.0", &"0".repeat(64), None);
        let bundle = check(&api).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("Svelo.AppImage");
        let cli = dir.path().join("svelo");
        std::fs::write(&image, b"old").unwrap();
        std::fs::write(&cli, b"old-cli").unwrap();
        let error =
            download_and_install_with_cli(&bundle, &How::AppImage(Some(image.clone())), Some(&cli))
                .expect_err("desktop mismatch");
        assert!(error.contains("checksum mismatch"), "{error}");
        assert_eq!(std::fs::read(&image).unwrap(), b"old");
        assert_eq!(std::fs::read(&cli).unwrap(), b"old-cli");

        let api = release("v999.0.0", &sha256_hex(PACKAGE), Some(&"0".repeat(64)));
        let bundle = check(&api).unwrap().unwrap();
        let error =
            download_and_install_with_cli(&bundle, &How::AppImage(Some(image.clone())), Some(&cli))
                .expect_err("cli mismatch");
        assert!(error.contains("CLI update failed"), "{error}");
        assert!(error.contains("checksum mismatch"), "{error}");
        assert_eq!(std::fs::read(&image).unwrap(), b"old");
        assert_eq!(std::fs::read(&cli).unwrap(), b"old-cli");
    }

    #[test]
    fn the_guard_starts_nothing_without_a_registered_program() {
        drop(QuitGuard);
        on_quit(Launch {
            program: "true".into(),
            args: Vec::new(),
        });
        assert!(ON_QUIT.with_borrow(Option::is_some));
        ON_QUIT.take();
        drop(QuitGuard);
    }
}
