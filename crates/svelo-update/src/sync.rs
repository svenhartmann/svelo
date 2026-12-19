//! Bidirectional updates keeping the desktop app and the CLI on the same
//! release:
//! - Desktop → CLI: [`available_bundle`] and [`install_desktop_and_cli`].
//! - CLI → Desktop: [`update_cli`] and [`update_cli_at`].
use std::ffi::OsString;
use std::path::Path;

use crate::binary::{self, Outcome};
use crate::companion::{self, Env, Os};
use crate::desktop::{self, How, Installed, Update};
use crate::http::{self, MAX_DOWNLOAD};
use crate::release::{self, Release};

/// A newer desktop package paired with the matching CLI archive of the same
/// release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub desktop: Update,
    pub cli: binary::Package,
}

/// The latest release's desktop package and matching CLI archive if newer than
/// `current`.
pub fn available_bundle(
    api: &str,
    current: &str,
    desktop_target: &str,
    cli_target: &str,
) -> Result<Option<Bundle>, String> {
    let latest = release::latest(api)?;
    if !latest.is_newer_than(current)? {
        return Ok(None);
    }
    let desktop = desktop::package_from(&latest, desktop_target)?;
    let cli = binary::package_from(&latest, cli_target)?;
    Ok(Some(Bundle { desktop, cli }))
}

/// Installs the desktop package and atomically updates (or freshly installs)
/// the CLI at `cli_target`. Stages the CLI before replacing the desktop app so
/// a CLI permission error leaves the desktop app untouched; if desktop falls
/// back to [`Installed::Manual`], the staged CLI is discarded.
pub fn install_desktop_and_cli(
    desktop_bytes: &[u8],
    update: &Update,
    how: &How,
    cli_binary: &[u8],
    cli_target: &Path,
) -> Result<Installed, String> {
    desktop::verify(desktop_bytes, update)?;
    if !how.can_self_install() {
        return Ok(Installed::Manual {
            page: update.page.clone(),
        });
    }
    let staged_cli =
        binary::stage_at(cli_target, cli_binary).map_err(|e| format!("CLI update failed: {e}"))?;
    let installed = desktop::install(desktop_bytes, update, how)?;
    if matches!(installed, Installed::Manual { .. }) {
        return Ok(installed);
    }
    staged_cli
        .commit()
        .map_err(|e| format!("CLI update failed: {e}"))?;
    Ok(installed)
}

/// Updates the running CLI and any already installed desktop app from the
/// latest published release at `api`.
pub fn update_cli(api: &str, target: &str, current: &str, check: bool) -> Result<Outcome, String> {
    let current_exe = std::env::current_exe().map_err(|e| format!("cannot locate svelo: {e}"))?;
    let desktop = if check {
        None
    } else {
        Os::current()
            .and_then(|os| companion::desktop_for_cli(os, &current_exe, &Env::system()))
            .map(companion::DesktopInstall::into_how)
    };
    let req = CliRequest {
        api,
        target,
        current,
        check,
        replace_self: true,
    };
    run_cli_update(&req, &current_exe, desktop)
}

/// Like [`update_cli`], installing the CLI at `cli_target` and optionally
/// updating `desktop` (used by tests to avoid replacing the test runner).
pub fn update_cli_at(
    api: &str,
    target: &str,
    current: &str,
    check: bool,
    cli_target: &Path,
    desktop: Option<How>,
) -> Result<Outcome, String> {
    let req = CliRequest {
        api,
        target,
        current,
        check,
        replace_self: false,
    };
    run_cli_update(&req, cli_target, desktop)
}

struct CliRequest<'a> {
    api: &'a str,
    target: &'a str,
    current: &'a str,
    check: bool,
    replace_self: bool,
}

fn run_cli_update(
    req: &CliRequest<'_>,
    cli_target: &Path,
    desktop: Option<How>,
) -> Result<Outcome, String> {
    let release = release::latest(req.api)?;
    let newer = release.is_newer_than(req.current)?;
    let latest = release.version.clone();
    if req.check || !newer {
        return Ok(Outcome {
            latest,
            update_available: newer,
            updated: false,
            desktop_updated: false,
            desktop_installer: None,
        });
    }
    let cli_bytes = binary::download_and_verify(&binary::package_from(&release, req.target)?)?;
    let desktop_plan = desktop
        .map(|how| prepare_desktop(&release, req.target, how))
        .transpose()?;
    apply_cli_update(
        &latest,
        cli_target,
        &cli_bytes,
        desktop_plan,
        req.replace_self,
    )
}

fn apply_cli_update(
    latest: &str,
    cli_target: &Path,
    cli_bytes: &[u8],
    desktop_plan: Option<(How, Update, Vec<u8>)>,
    replace_self: bool,
) -> Result<Outcome, String> {
    let staged = binary::stage_at(cli_target, cli_bytes)?;
    let (desktop_updated, desktop_installer) = match desktop_plan {
        Some((how, update, bytes)) => install_companion_desktop(&bytes, &update, &how)?,
        None => (false, None),
    };
    if replace_self {
        staged.replace_running()?;
    } else {
        staged.commit()?;
    }
    Ok(Outcome {
        latest: latest.to_string(),
        update_available: true,
        updated: true,
        desktop_updated,
        desktop_installer,
    })
}

fn prepare_desktop(
    release: &Release,
    target: &str,
    how: How,
) -> Result<(How, Update, Vec<u8>), String> {
    let desk_target = how.package_target(&desktop::desktop_target(target));
    let update = desktop::package_from(release, &desk_target)?;
    let bytes = http::download(&update.url, MAX_DOWNLOAD)?;
    desktop::verify(&bytes, &update)?;
    Ok((how, update, bytes))
}

type CompanionResult = (bool, Option<(OsString, Vec<OsString>)>);

fn install_companion_desktop(
    bytes: &[u8],
    update: &Update,
    how: &How,
) -> Result<CompanionResult, String> {
    match desktop::install(bytes, update, how).map_err(|e| format!("desktop update failed: {e}"))? {
        Installed::Replaced { .. } => Ok((true, None)),
        Installed::RunBeforeQuit { program, args } => Ok((true, Some((program, args)))),
        Installed::Manual { page } => Err(format!(
            "cannot update installed desktop app (not writable); download manually from {page} or set SVELO_DESKTOP=0"
        )),
    }
}
