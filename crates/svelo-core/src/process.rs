//! Child processes without a console window. A Windows GUI program has no
//! console, so every console child (git, dotnet, java, …) would open one of
//! its own; the desktop app calls [`hide_child_windows`] at start-up.
use std::ffi::OsStr;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

static HIDE: AtomicBool = AtomicBool::new(false);

/// Start the children of later [`command`]s without a console window.
pub fn hide_child_windows() {
    HIDE.store(true, Ordering::Relaxed);
}

/// `Command::new`, honouring [`hide_child_windows`] on Windows.
// ponytail: not enforced by clippy (156 call sites incl. tests); a spawn without it flashes a console in the desktop app.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    if HIDE.load(Ordering::Relaxed) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hidden children still hand their output back through pipes.
    #[test]
    fn hidden_children_still_report_their_output() {
        hide_child_windows();
        let output = command("git").arg("--version").output().unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("git version"));
    }
}
