//! Discovery of the companion binary (CLI for the desktop app, desktop app for
//! the CLI) across macOS, Linux, and Windows installation layouts.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::desktop::{How, SystemRunner};
use crate::macos_bundle;

/// Target operating system for companion path resolution (injectable for tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
}

impl Os {
    pub fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Os::MacOs)
        } else if cfg!(target_os = "linux") {
            Some(Os::Linux)
        } else if cfg!(windows) {
            Some(Os::Windows)
        } else {
            None
        }
    }
}

/// Environment variables consulted during companion discovery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Env {
    pub install_dir: Option<PathBuf>,
    pub app_dir: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub program_files: Option<PathBuf>,
    pub path: Option<OsString>,
    pub skip_desktop: bool,
}

impl Env {
    pub fn system() -> Self {
        Self {
            install_dir: non_empty_path("SVELO_INSTALL_DIR"),
            app_dir: non_empty_path("SVELO_APP_DIR"),
            home: non_empty_path("HOME").or_else(|| non_empty_path("USERPROFILE")),
            local_app_data: non_empty_path("LOCALAPPDATA"),
            program_files: non_empty_path("ProgramFiles"),
            path: std::env::var_os("PATH").filter(|v| !v.is_empty()),
            skip_desktop: std::env::var_os("SVELO_DESKTOP")
                .or_else(|| std::env::var_os("ARCHGUARD_DESKTOP"))
                .is_some_and(|v| v == "0"),
        }
    }
}

/// An existing desktop installation discovered for `svelo update`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopInstall {
    MacBundle(PathBuf),
    AppImage(PathBuf),
    Portable(PathBuf),
    Msi(PathBuf),
}

impl DesktopInstall {
    pub fn into_how(self) -> How {
        match self {
            DesktopInstall::MacBundle(exe) => How::MacBundle {
                exe,
                runner: Box::new(SystemRunner),
            },
            DesktopInstall::AppImage(path) => How::AppImage(Some(path)),
            DesktopInstall::Portable(exe) => How::Portable { exe },
            DesktopInstall::Msi(temp_dir) => How::Msi { temp_dir },
        }
    }
}

/// Resolves where the desktop app should update or freshly install the CLI on
/// the current operating system.
pub fn cli_target(how: &How) -> Option<PathBuf> {
    cli_target_for(Os::current()?, how, &Env::system())
}

/// Resolves where the desktop app should update or freshly install the CLI.
pub fn cli_target_for(os: Os, how: &How, env: &Env) -> Option<PathBuf> {
    let name = if os == Os::Windows {
        "svelo.exe"
    } else {
        "svelo"
    };
    if let Some(dir) = &env.install_dir {
        return Some(dir.join(name));
    }
    if let Some(existing) = find_existing_cli(os, how, env, name) {
        return Some(existing);
    }
    default_cli_target(os, how, env, name)
}

/// Finds an already installed desktop app for `svelo update`, or `None`.
pub fn desktop_for_cli(os: Os, cli_exe: &Path, env: &Env) -> Option<DesktopInstall> {
    if env.skip_desktop {
        return None;
    }
    match os {
        Os::MacOs => find_macos_bundle(env).map(DesktopInstall::MacBundle),
        Os::Linux => find_linux_appimage(cli_exe, env).map(DesktopInstall::AppImage),
        Os::Windows => find_windows_desktop(cli_exe, env),
    }
}

/// Computes the updates folder used to save a downloaded `.msi`.
pub(crate) fn msi_temp_dir(env: &Env) -> PathBuf {
    env.local_app_data
        .as_ref()
        .map(|dir| {
            let p = dir.join("Svelo").join("updates");
            let _ = std::fs::create_dir_all(&p);
            p
        })
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn non_empty_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn existing_file(path: PathBuf) -> Option<PathBuf> {
    let resolved = resolve_symlink(path)?;
    if !std::fs::metadata(&resolved).is_ok_and(|m| m.is_file()) {
        return None;
    }
    if macos_bundle::bundle_of(&resolved).is_some() {
        return None;
    }
    Some(resolved)
}

fn resolve_symlink(mut path: PathBuf) -> Option<PathBuf> {
    for _ in 0..8 {
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_symlink() {
            return Some(path);
        }
        let target = std::fs::read_link(&path).ok()?;
        path = if target.is_absolute() {
            target
        } else {
            path.parent()?.join(target)
        };
    }
    None
}

fn find_existing_cli(os: Os, how: &How, env: &Env, name: &str) -> Option<PathBuf> {
    if let Some(sibling) = desktop_sibling(how, name).and_then(existing_file) {
        return Some(sibling);
    }
    if let Some(path_var) = &env.path {
        for dir in std::env::split_paths(path_var) {
            if let Some(found) = existing_file(dir.join(name)) {
                return Some(found);
            }
        }
    }
    for dir in standard_cli_dirs(os, env) {
        if let Some(found) = existing_file(dir.join(name)) {
            return Some(found);
        }
    }
    None
}

fn desktop_sibling(how: &How, name: &str) -> Option<PathBuf> {
    let path = match how {
        How::AppImage(Some(p)) => p.as_path(),
        How::Portable { exe } => exe.as_path(),
        _ => return None,
    };
    path.parent().map(|dir| dir.join(name))
}

fn standard_cli_dirs(os: Os, env: &Env) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if os == Os::Windows {
        if let Some(local) = &env.local_app_data {
            dirs.push(local.join("Programs").join("svelo"));
        }
    } else if let Some(home) = &env.home {
        dirs.push(home.join(".local").join("bin"));
    }
    if let Some(home) = &env.home {
        dirs.push(home.join(".cargo").join("bin"));
    }
    dirs
}

fn default_cli_target(os: Os, how: &How, env: &Env, name: &str) -> Option<PathBuf> {
    if let How::Portable { exe } = how
        && let Some(dir) = exe.parent()
    {
        return Some(dir.join(name));
    }
    if os == Os::Windows {
        env.local_app_data
            .as_ref()
            .map(|d| d.join("Programs").join("svelo").join(name))
    } else {
        env.home
            .as_ref()
            .map(|h| h.join(".local").join("bin").join(name))
    }
}

fn find_macos_bundle(env: &Env) -> Option<PathBuf> {
    let mut bundles = Vec::new();
    if let Some(dir) = &env.app_dir {
        bundles.push(dir.join("Svelo.app"));
    } else {
        if let Some(home) = &env.home {
            bundles.push(home.join("Applications").join("Svelo.app"));
        }
        bundles.push(PathBuf::from("/Applications/Svelo.app"));
    }
    bundles.into_iter().find_map(|bundle| {
        let exe = bundle.join("Contents/MacOS/svelo-desktop");
        std::fs::metadata(&exe)
            .is_ok_and(|m| m.is_file())
            .then_some(exe)
    })
}

fn find_linux_appimage(cli_exe: &Path, env: &Env) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = &env.install_dir {
        candidates.push(dir.join("svelo-desktop"));
    } else {
        if let Some(dir) = cli_exe.parent() {
            candidates.push(dir.join("svelo-desktop"));
        }
        if let Some(home) = &env.home {
            candidates.push(home.join(".local/bin/svelo-desktop"));
        }
    }
    candidates.into_iter().find_map(existing_file)
}

fn find_windows_desktop(cli_exe: &Path, env: &Env) -> Option<DesktopInstall> {
    let msi_exe = env
        .program_files
        .as_ref()
        .map(|pf| pf.join("Svelo").join("svelo-desktop.exe"));
    let mut portable = Vec::new();
    if let Some(dir) = &env.install_dir {
        portable.push(dir.join("svelo-desktop.exe"));
    } else {
        if let Some(dir) = cli_exe.parent() {
            portable.push(dir.join("svelo-desktop.exe"));
        }
        if let Some(local) = &env.local_app_data {
            portable.push(
                local
                    .join("Programs")
                    .join("svelo")
                    .join("svelo-desktop.exe"),
            );
        }
    }
    for candidate in portable {
        let Some(found) = existing_file(candidate) else {
            continue;
        };
        let is_msi = msi_exe
            .as_ref()
            .is_some_and(|m| found.as_os_str().eq_ignore_ascii_case(m.as_os_str()));
        if !is_msi {
            return Some(DesktopInstall::Portable(found));
        }
    }
    if env.install_dir.is_none()
        && msi_exe
            .as_ref()
            .is_some_and(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file()))
    {
        return Some(DesktopInstall::Msi(msi_temp_dir(env)));
    }
    None
}
