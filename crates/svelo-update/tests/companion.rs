//! Bidirectional update tests:
//! - Desktop → CLI: `sync::available_bundle` and `sync::install_desktop_and_cli`
//!   update an existing CLI, install the CLI fresh when absent, fail cleanly
//!   (leaving desktop untouched) on CLI checksum/permission errors, and never
//!   touch the CLI when desktop falls back to manual download.
//! - CLI → Desktop: `sync::update_cli_at` updates an installed desktop app from
//!   the same release (AppImage, macOS bundle, Windows portable, MSI), skips
//!   desktop when absent, and fails before replacing the CLI when desktop
//!   verification or permissions fail.
//! - Companion discovery across macOS, Linux, and Windows layouts.
mod stub;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;

use svelo_update::binary;
use svelo_update::checksum::sha256_hex;
use svelo_update::companion::{self, DesktopInstall, Env, Os};
use svelo_update::desktop::{self, How, Installed, Runner};
use svelo_update::sync;

const DESKTOP_PKG: &[u8] = b"new desktop image";
const CLI_BIN: &[u8] = b"#!/bin/sh\necho cli-0.9.0\n";
const LINUX_GNU: &str = "x86_64-unknown-linux-gnu";
const LINUX_MUSL: &str = "x86_64-unknown-linux-musl";

fn cli_tar_gz(
    version: &str,
    target: &str,
    binary: &[u8],
    info_sha: Option<&str>,
) -> (String, Vec<u8>) {
    let stem = format!("svelo-{version}-{target}");
    let digest = info_sha
        .map(str::to_string)
        .unwrap_or_else(|| sha256_hex(binary));
    let info = format!(
        "{{\"version\": \"{version}\", \"target\": \"{target}\", \"binary_sha256\": \"{digest}\"}}\n"
    );
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (name, data, mode) in [
        ("svelo", binary, 0o755),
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

fn portable_zip(version: &str, exe_bytes: &[u8]) -> (String, Vec<u8>) {
    let name = format!("Svelo-{version}-x86_64-pc-windows-msvc-portable.zip");
    let stem = name.strip_suffix(".zip").unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    out.start_file(
        format!("{stem}/svelo-desktop.exe"),
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    out.write_all(exe_bytes).unwrap();
    (name, out.finish().unwrap().into_inner())
}

fn cli_zip(version: &str, binary: &[u8]) -> (String, Vec<u8>) {
    let target = "x86_64-pc-windows-msvc";
    let stem = format!("svelo-{version}-{target}");
    let info = format!(
        "{{\"version\": \"{version}\", \"target\": \"{target}\", \"binary_sha256\": \"{}\"}}\n",
        sha256_hex(binary)
    );
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        ("svelo.exe", binary),
        ("release-info.json", info.as_bytes()),
    ] {
        out.start_file(
            format!("{stem}/{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        out.write_all(data).unwrap();
    }
    (format!("{stem}.zip"), out.finish().unwrap().into_inner())
}

struct FullRelease {
    tag: String,
    desktop_name: String,
    desktop_bytes: Vec<u8>,
    desktop_digest: String,
    cli_name: String,
    cli_bytes: Vec<u8>,
    cli_digest: String,
}

fn serve_full(spec: FullRelease) -> String {
    let assets = [
        spec.desktop_name.clone(),
        desktop::SUMS.to_string(),
        spec.cli_name.clone(),
        "SHA256SUMS".to_string(),
    ];
    stub::serve(move |base| {
        let refs: Vec<&str> = assets.iter().map(String::as_str).collect();
        HashMap::from([
            (
                stub::LATEST.to_string(),
                stub::latest_json(base, &spec.tag, &refs),
            ),
            (
                format!("/download/{}", spec.desktop_name),
                spec.desktop_bytes,
            ),
            (
                format!("/download/{}", desktop::SUMS),
                format!("{}  {}\n", spec.desktop_digest, spec.desktop_name).into_bytes(),
            ),
            (format!("/download/{}", spec.cli_name), spec.cli_bytes),
            (
                "/download/SHA256SUMS".to_string(),
                format!("{}  {}\n", spec.cli_digest, spec.cli_name).into_bytes(),
            ),
        ])
    })
}

fn linux_release(tag: &str) -> String {
    let version = tag.trim_start_matches('v');
    let desktop_name = format!("Svelo-{version}-{LINUX_GNU}.AppImage");
    let (cli_name, cli_bytes) = cli_tar_gz(version, LINUX_MUSL, CLI_BIN, None);
    serve_full(FullRelease {
        tag: tag.into(),
        desktop_name,
        desktop_bytes: DESKTOP_PKG.to_vec(),
        desktop_digest: sha256_hex(DESKTOP_PKG),
        cli_name,
        cli_digest: sha256_hex(&cli_bytes),
        cli_bytes,
    })
}

#[test]
fn desktop_target_maps_linux_musl_to_gnu_and_keeps_others() {
    assert_eq!(desktop::desktop_target(LINUX_MUSL), LINUX_GNU);
    assert_eq!(
        desktop::desktop_target("aarch64-unknown-linux-musl"),
        "aarch64-unknown-linux-gnu"
    );
    assert_eq!(
        desktop::desktop_target("aarch64-apple-darwin"),
        "aarch64-apple-darwin"
    );
    assert_eq!(
        desktop::desktop_target("x86_64-pc-windows-msvc"),
        "x86_64-pc-windows-msvc"
    );
}

#[test]
fn desktop_update_installs_cli_fresh_when_not_present_yet() {
    let api = linux_release("v0.9.0");
    let bundle = sync::available_bundle(&api, "0.2.1", LINUX_GNU, LINUX_GNU)
        .unwrap()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("svelo-desktop");
    std::fs::write(&image, b"old desktop").unwrap();
    // Nested directory that does not exist yet: must be created for a fresh CLI install.
    let cli_path = dir.path().join("bin").join("svelo");
    assert!(!cli_path.exists());

    let desktop_bytes =
        svelo_update::http::download(&bundle.desktop.url, svelo_update::http::MAX_DOWNLOAD)
            .unwrap();
    let cli_bytes = binary::download_and_verify(&bundle.cli).unwrap();
    let installed = sync::install_desktop_and_cli(
        &desktop_bytes,
        &bundle.desktop,
        &How::AppImage(Some(image.clone())),
        &cli_bytes,
        &cli_path,
    )
    .unwrap();

    assert_eq!(
        installed,
        Installed::Replaced {
            path: image.clone()
        }
    );
    assert_eq!(std::fs::read(&image).unwrap(), DESKTOP_PKG);
    assert_eq!(std::fs::read(&cli_path).unwrap(), CLI_BIN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&cli_path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}

#[test]
fn desktop_update_replaces_existing_cli_and_leaves_no_staging_files() {
    let api = linux_release("v0.9.0");
    let bundle = sync::available_bundle(&api, "0.2.1", LINUX_GNU, LINUX_GNU)
        .unwrap()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("svelo-desktop");
    let cli_path = dir.path().join("svelo");
    std::fs::write(&image, b"old desktop").unwrap();
    std::fs::write(&cli_path, b"old cli").unwrap();

    let desktop_bytes =
        svelo_update::http::download(&bundle.desktop.url, svelo_update::http::MAX_DOWNLOAD)
            .unwrap();
    let cli_bytes = binary::download_and_verify(&bundle.cli).unwrap();
    sync::install_desktop_and_cli(
        &desktop_bytes,
        &bundle.desktop,
        &How::AppImage(Some(image.clone())),
        &cli_bytes,
        &cli_path,
    )
    .unwrap();

    assert_eq!(std::fs::read(&image).unwrap(), DESKTOP_PKG);
    assert_eq!(std::fs::read(&cli_path).unwrap(), CLI_BIN);
    let mut entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["svelo", "svelo-desktop"]);
}

#[cfg(unix)]
#[test]
fn desktop_update_fails_without_touching_desktop_when_cli_dir_is_read_only() {
    use std::os::unix::fs::PermissionsExt;

    let api = linux_release("v0.9.0");
    let bundle = sync::available_bundle(&api, "0.2.1", LINUX_GNU, LINUX_GNU)
        .unwrap()
        .unwrap();
    let desktop_dir = tempfile::tempdir().unwrap();
    let cli_dir = tempfile::tempdir().unwrap();
    let image = desktop_dir.path().join("svelo-desktop");
    let cli_path = cli_dir.path().join("svelo");
    std::fs::write(&image, b"old desktop").unwrap();
    std::fs::write(&cli_path, b"old cli").unwrap();
    std::fs::set_permissions(cli_dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

    let desktop_bytes =
        svelo_update::http::download(&bundle.desktop.url, svelo_update::http::MAX_DOWNLOAD)
            .unwrap();
    let cli_bytes = binary::download_and_verify(&bundle.cli).unwrap();
    let err = sync::install_desktop_and_cli(
        &desktop_bytes,
        &bundle.desktop,
        &How::AppImage(Some(image.clone())),
        &cli_bytes,
        &cli_path,
    )
    .unwrap_err();
    std::fs::set_permissions(cli_dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(err.contains("CLI"), "{err}");
    assert_eq!(std::fs::read(&image).unwrap(), b"old desktop");
    assert_eq!(std::fs::read(&cli_path).unwrap(), b"old cli");
}

#[cfg(unix)]
#[test]
fn desktop_manual_fallback_leaves_cli_untouched() {
    use std::os::unix::fs::PermissionsExt;

    let api = linux_release("v0.9.0");
    let bundle = sync::available_bundle(&api, "0.2.1", LINUX_GNU, LINUX_GNU)
        .unwrap()
        .unwrap();
    let desktop_dir = tempfile::tempdir().unwrap();
    let cli_dir = tempfile::tempdir().unwrap();
    let image = desktop_dir.path().join("svelo-desktop");
    let cli_path = cli_dir.path().join("svelo");
    std::fs::write(&image, b"old desktop").unwrap();
    std::fs::write(&cli_path, b"old cli").unwrap();
    std::fs::set_permissions(desktop_dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

    let desktop_bytes =
        svelo_update::http::download(&bundle.desktop.url, svelo_update::http::MAX_DOWNLOAD)
            .unwrap();
    let cli_bytes = binary::download_and_verify(&bundle.cli).unwrap();
    let result = sync::install_desktop_and_cli(
        &desktop_bytes,
        &bundle.desktop,
        &How::AppImage(Some(image.clone())),
        &cli_bytes,
        &cli_path,
    )
    .unwrap();
    std::fs::set_permissions(desktop_dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        result,
        Installed::Manual {
            page: bundle.desktop.page.clone()
        }
    );
    assert_eq!(std::fs::read(&image).unwrap(), b"old desktop");
    assert_eq!(std::fs::read(&cli_path).unwrap(), b"old cli");
    // Staged CLI file must have been cleaned up on fallback.
    let entries: Vec<_> = std::fs::read_dir(cli_dir.path()).unwrap().collect();
    assert_eq!(entries.len(), 1);
}

#[test]
fn cli_update_also_updates_installed_linux_appimage_from_musl_target() {
    let api = linux_release("v0.9.0");
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("svelo");
    let appimage = dir.path().join("svelo-desktop");
    std::fs::write(&cli, b"old cli").unwrap();
    std::fs::write(&appimage, b"old appimage").unwrap();

    let outcome = sync::update_cli_at(
        &api,
        LINUX_MUSL,
        "0.2.1",
        false,
        &cli,
        Some(How::AppImage(Some(appimage.clone()))),
    )
    .unwrap();

    assert!(outcome.updated);
    assert!(outcome.desktop_updated);
    assert_eq!(outcome.latest, "0.9.0");
    assert_eq!(std::fs::read(&cli).unwrap(), CLI_BIN);
    assert_eq!(std::fs::read(&appimage).unwrap(), DESKTOP_PKG);
}

#[test]
fn cli_update_updates_cli_alone_when_no_desktop_is_installed() {
    let (cli_name, cli_bytes) = cli_tar_gz("0.9.0", LINUX_MUSL, CLI_BIN, None);
    let cli_digest = sha256_hex(&cli_bytes);
    let api = stub::serve(move |base| {
        HashMap::from([
            (
                stub::LATEST.to_string(),
                stub::latest_json(base, "v0.9.0", &[&cli_name, "SHA256SUMS"]),
            ),
            (format!("/download/{cli_name}"), cli_bytes),
            (
                "/download/SHA256SUMS".to_string(),
                format!("{cli_digest}  {cli_name}\n").into_bytes(),
            ),
        ])
    });
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("svelo");
    std::fs::write(&cli, b"old cli").unwrap();

    let outcome = sync::update_cli_at(&api, LINUX_MUSL, "0.2.1", false, &cli, None).unwrap();

    assert!(outcome.updated);
    assert!(!outcome.desktop_updated);
    assert_eq!(std::fs::read(&cli).unwrap(), CLI_BIN);
}

#[test]
fn cli_update_also_updates_windows_portable_desktop_zip() {
    let (desk_name, desk_bytes) = portable_zip("0.9.0", b"new desktop exe");
    let (cli_name, cli_bytes) = cli_zip("0.9.0", b"new cli exe");
    let api = serve_full(FullRelease {
        tag: "v0.9.0".into(),
        desktop_name: desk_name,
        desktop_digest: sha256_hex(&desk_bytes),
        desktop_bytes: desk_bytes,
        cli_name,
        cli_digest: sha256_hex(&cli_bytes),
        cli_bytes,
    });
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("svelo.exe");
    let desktop = dir.path().join("svelo-desktop.exe");
    std::fs::write(&cli, b"old cli").unwrap();
    std::fs::write(&desktop, b"old desktop").unwrap();

    let outcome = sync::update_cli_at(
        &api,
        "x86_64-pc-windows-msvc",
        "0.2.1",
        false,
        &cli,
        Some(How::Portable {
            exe: desktop.clone(),
        }),
    )
    .unwrap();

    assert!(outcome.updated);
    assert!(outcome.desktop_updated);
    assert_eq!(std::fs::read(&cli).unwrap(), b"new cli exe");
    assert_eq!(std::fs::read(&desktop).unwrap(), b"new desktop exe");
}

#[test]
fn cli_update_keeps_cli_untouched_when_desktop_checksum_mismatches() {
    let (cli_name, cli_bytes) = cli_tar_gz("0.9.0", LINUX_MUSL, CLI_BIN, None);
    let api = serve_full(FullRelease {
        tag: "v0.9.0".into(),
        desktop_name: format!("Svelo-0.9.0-{LINUX_GNU}.AppImage"),
        desktop_bytes: DESKTOP_PKG.to_vec(),
        desktop_digest: "0".repeat(64),
        cli_name,
        cli_digest: sha256_hex(&cli_bytes),
        cli_bytes,
    });
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("svelo");
    let appimage = dir.path().join("svelo-desktop");
    std::fs::write(&cli, b"old cli").unwrap();
    std::fs::write(&appimage, b"old appimage").unwrap();

    let err = sync::update_cli_at(
        &api,
        LINUX_MUSL,
        "0.2.1",
        false,
        &cli,
        Some(How::AppImage(Some(appimage.clone()))),
    )
    .unwrap_err();

    assert!(err.contains("checksum"), "{err}");
    assert_eq!(std::fs::read(&cli).unwrap(), b"old cli");
    assert_eq!(std::fs::read(&appimage).unwrap(), b"old appimage");
}

#[cfg(unix)]
#[derive(Clone, Default)]
struct FakeHdiutil {
    calls: Rc<RefCell<Vec<Vec<String>>>>,
}

#[cfg(unix)]
impl Runner for FakeHdiutil {
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String> {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().map(|a| a.to_string_lossy().into_owned()));
        self.calls.borrow_mut().push(call.clone());
        if call[1] == "attach" {
            let mount = PathBuf::from(&call[call.len() - 2]);
            let app = mount.join("Svelo.app/Contents/MacOS");
            std::fs::create_dir_all(&app).unwrap();
            std::fs::write(app.join("svelo-desktop"), b"new mac desktop").unwrap();
        }
        Ok(())
    }
}

#[cfg(unix)]
#[test]
fn cli_update_also_updates_installed_macos_app_bundle() {
    let target = "aarch64-apple-darwin";
    let (cli_name, cli_bytes) = cli_tar_gz("0.9.0", target, CLI_BIN, None);
    let api = serve_full(FullRelease {
        tag: "v0.9.0".into(),
        desktop_name: format!("Svelo-0.9.0-{target}.dmg"),
        desktop_bytes: DESKTOP_PKG.to_vec(),
        desktop_digest: sha256_hex(DESKTOP_PKG),
        cli_name,
        cli_digest: sha256_hex(&cli_bytes),
        cli_bytes,
    });
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("svelo");
    std::fs::write(&cli, b"old cli").unwrap();
    let bundle = dir.path().join("Svelo.app");
    let macos_exe = bundle.join("Contents/MacOS/svelo-desktop");
    std::fs::create_dir_all(macos_exe.parent().unwrap()).unwrap();
    std::fs::write(&macos_exe, b"old mac desktop").unwrap();

    let runner = FakeHdiutil::default();
    let outcome = sync::update_cli_at(
        &api,
        target,
        "0.2.1",
        false,
        &cli,
        Some(How::MacBundle {
            exe: macos_exe.clone(),
            runner: Box::new(runner),
        }),
    )
    .unwrap();

    assert!(outcome.updated);
    assert!(outcome.desktop_updated);
    assert_eq!(std::fs::read(&cli).unwrap(), CLI_BIN);
    assert_eq!(std::fs::read(&macos_exe).unwrap(), b"new mac desktop");
}

#[test]
fn companion_cli_discovery_handles_override_sibling_path_standard_and_fresh_install() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let local_bin = home.join(".local/bin");
    let cargo_bin = home.join(".cargo/bin");
    let custom_dir = dir.path().join("custom");
    std::fs::create_dir_all(&local_bin).unwrap();
    std::fs::create_dir_all(&cargo_bin).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();

    // 1. Fresh install on macOS (no CLI anywhere) falls back to $HOME/.local/bin/svelo.
    let base_env = Env {
        install_dir: None,
        app_dir: None,
        home: Some(home.clone()),
        local_app_data: None,
        program_files: None,
        path: None,
        skip_desktop: false,
    };
    let mac_how = How::MacBundle {
        exe: PathBuf::from("/Applications/Svelo.app/Contents/MacOS/svelo-desktop"),
        runner: Box::new(desktop::SystemRunner),
    };
    assert_eq!(
        companion::cli_target_for(Os::MacOs, &mac_how, &base_env),
        Some(local_bin.join("svelo"))
    );

    // 2. Existing cargo install found when ~/.local/bin has no CLI (e.g. Finder-launched macOS app).
    std::fs::write(cargo_bin.join("svelo"), b"cargo").unwrap();
    assert_eq!(
        companion::cli_target_for(Os::MacOs, &mac_how, &base_env),
        Some(cargo_bin.join("svelo"))
    );

    // 3. Existing CLI on PATH takes precedence over ~/.cargo/bin fallback.
    std::fs::write(custom_dir.join("svelo"), b"path").unwrap();
    let env_with_path = Env {
        path: Some(custom_dir.as_os_str().to_owned()),
        ..base_env.clone()
    };
    assert_eq!(
        companion::cli_target_for(Os::MacOs, &mac_how, &env_with_path),
        Some(custom_dir.join("svelo"))
    );

    // 4. Explicit SVELO_INSTALL_DIR always overrides everything.
    let override_dir = dir.path().join("override");
    let env_override = Env {
        install_dir: Some(override_dir.clone()),
        ..env_with_path.clone()
    };
    assert_eq!(
        companion::cli_target_for(Os::MacOs, &mac_how, &env_override),
        Some(override_dir.join("svelo"))
    );

    // 5. Linux AppImage sibling CLI wins over PATH.
    let app_dir = dir.path().join("appdir");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("svelo"), b"sibling").unwrap();
    let linux_how = How::AppImage(Some(app_dir.join("svelo-desktop")));
    assert_eq!(
        companion::cli_target_for(Os::Linux, &linux_how, &env_with_path),
        Some(app_dir.join("svelo"))
    );

    // 6. Windows portable fresh install goes next to svelo-desktop.exe.
    let win_dir = dir.path().join("winportable");
    std::fs::create_dir_all(&win_dir).unwrap();
    let win_how = How::Portable {
        exe: win_dir.join("svelo-desktop.exe"),
    };
    let win_env = Env {
        install_dir: None,
        app_dir: None,
        home: Some(home.clone()),
        local_app_data: Some(dir.path().join("LocalAppData")),
        program_files: Some(dir.path().join("ProgramFiles")),
        path: None,
        skip_desktop: false,
    };
    assert_eq!(
        companion::cli_target_for(Os::Windows, &win_how, &win_env),
        Some(win_dir.join("svelo.exe"))
    );

    // 7. Windows MSI fresh install goes to %LOCALAPPDATA%\Programs\svelo\svelo.exe.
    let msi_how = How::Msi {
        temp_dir: dir.path().to_path_buf(),
    };
    assert_eq!(
        companion::cli_target_for(Os::Windows, &msi_how, &win_env),
        Some(
            dir.path()
                .join("LocalAppData")
                .join("Programs")
                .join("svelo")
                .join("svelo.exe")
        )
    );
}

#[test]
fn companion_desktop_discovery_finds_only_installed_desktop_and_respects_opt_out() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let cli = dir.path().join("bin/svelo");
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, b"cli").unwrap();

    let empty_env = Env {
        install_dir: None,
        app_dir: Some(dir.path().join("apps")),
        home: Some(home.clone()),
        local_app_data: Some(dir.path().join("local")),
        program_files: Some(dir.path().join("pf")),
        path: None,
        skip_desktop: false,
    };
    // Nothing installed → None on all platforms.
    assert_eq!(
        companion::desktop_for_cli(Os::MacOs, &cli, &empty_env),
        None
    );
    assert_eq!(
        companion::desktop_for_cli(Os::Linux, &cli, &empty_env),
        None
    );
    assert_eq!(
        companion::desktop_for_cli(Os::Windows, &cli, &empty_env),
        None
    );

    // macOS bundle in SVELO_APP_DIR.
    let mac_exe = dir
        .path()
        .join("apps/Svelo.app/Contents/MacOS/svelo-desktop");
    std::fs::create_dir_all(mac_exe.parent().unwrap()).unwrap();
    std::fs::write(&mac_exe, b"app").unwrap();
    assert_eq!(
        companion::desktop_for_cli(Os::MacOs, &cli, &empty_env),
        Some(DesktopInstall::MacBundle(mac_exe.clone()))
    );
    // SVELO_DESKTOP=0 skips it.
    let skip_env = Env {
        skip_desktop: true,
        ..empty_env.clone()
    };
    assert_eq!(companion::desktop_for_cli(Os::MacOs, &cli, &skip_env), None);

    // Linux sibling AppImage.
    let linux_app = dir.path().join("bin/svelo-desktop");
    std::fs::write(&linux_app, b"appimage").unwrap();
    assert_eq!(
        companion::desktop_for_cli(Os::Linux, &cli, &empty_env),
        Some(DesktopInstall::AppImage(linux_app))
    );

    // Windows MSI when no portable exe exists, and portable preferred over MSI.
    let msi_exe = dir.path().join("pf/Svelo/svelo-desktop.exe");
    std::fs::create_dir_all(msi_exe.parent().unwrap()).unwrap();
    std::fs::write(&msi_exe, b"msi").unwrap();
    assert!(matches!(
        companion::desktop_for_cli(Os::Windows, &cli, &empty_env),
        Some(DesktopInstall::Msi(_))
    ));
    let portable_exe = dir.path().join("bin/svelo-desktop.exe");
    std::fs::write(&portable_exe, b"portable").unwrap();
    assert_eq!(
        companion::desktop_for_cli(Os::Windows, &cli, &empty_env),
        Some(DesktopInstall::Portable(portable_exe))
    );
}
