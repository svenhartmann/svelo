//! Confinement of a project's compiler tooling (ADR 0007): rust-analyzer
//! and the project's TypeScript compiler read the repository's own
//! configuration and so may run code from it. Confined, they read only the
//! system, their toolchain and the project, write only a scratch
//! directory, start only toolchain programs and have no network.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use svelo_core::CanonicalPath;

#[cfg(not(any(target_os = "linux", windows)))]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Whether this platform confines the tooling: macOS with `sandbox-exec`,
/// Linux with Landlock including its network rules (kernel 6.7+), Windows
/// with an AppContainer through the `svelo-confine` starter.
pub(crate) fn available() -> bool {
    #[cfg(target_os = "linux")]
    return linux::available();
    #[cfg(windows)]
    return launcher().is_some();
    #[cfg(not(any(target_os = "linux", windows)))]
    return cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).exists();
}

/// The `svelo-confine` starter next to the running program (or one
/// directory up). Test binaries run deeper below `target/debug`: in `deps`,
/// or in Cargo's newer `build/<package>/<hash>/out`.
#[cfg(windows)]
fn launcher() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let levels = if cfg!(test) { 5 } else { 2 };
    exe.ancestors()
        .skip(1)
        .take(levels)
        .map(|d| d.join("svelo-confine.exe"))
        .find(|p| p.is_file())
}

/// `program` as a command that runs confined to `project` (read) and
/// `scratch` (read and write), where [`available`]; elsewhere as is.
#[cfg(test)]
pub(crate) fn command(program: &OsStr, project: &Path, scratch: &Path) -> Command {
    reading_with_env(program, project, scratch, &[], &[])
}

/// [`command`] with extra environment variables forwarded into the sandbox
/// (including `--env` allowlisting for Windows `svelo-confine`).
pub(crate) fn with_env(
    program: &OsStr,
    project: &Path,
    scratch: &Path,
    extra_env: &[(&str, OsString)],
) -> Command {
    reading_with_env(program, project, scratch, &[], extra_env)
}

/// [`command`] that may also read `read` (directories or files), such as a
/// compiler installed outside the project.
pub(crate) fn reading(
    program: &OsStr,
    project: &Path,
    scratch: &Path,
    read: &[PathBuf],
) -> Command {
    reading_with_env(program, project, scratch, read, &[])
}

fn reading_with_env(
    program: &OsStr,
    project: &Path,
    scratch: &Path,
    read: &[PathBuf],
    extra_env: &[(&str, OsString)],
) -> Command {
    if !available() {
        let mut command = svelo_core::command(program);
        for (name, value) in extra_env {
            command.env(name, value);
        }
        return command;
    }
    let program = resolve(program);
    let mut command = confined(&program, project, scratch, read, extra_env);
    // svelo-confine needs the whole environment to create its
    // AppContainer profile; it narrows it to `--env` for the program.
    if cfg!(windows) {
        for (name, value) in extra_env {
            command.env(name, value);
        }
        return command;
    }
    command.env_clear();
    for name in ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for (name, value) in extra_env {
        command.env(name, value);
    }
    command
}

/// The environment confined tools get: finding programs (rustup's proxies,
/// cargo, rustc, node through `PATH`), the toolchain, temporary files, the
/// locale and, on Windows, the system and profile directories. Everything
/// else (tokens, agent sockets, `NODE_OPTIONS`) stays outside.
const ENVIRONMENT: [&str; 16] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTUP_TOOLCHAIN",
    "LANG",
    "LC_ALL",
    "SystemRoot",
    "windir",
    "USERPROFILE",
    "LOCALAPPDATA",
    "PATHEXT",
    "ComSpec",
];

fn confined(
    program: &Path,
    project: &Path,
    scratch: &Path,
    read: &[PathBuf],
    extra_env: &[(&str, OsString)],
) -> Command {
    #[cfg(not(windows))]
    let _ = extra_env;
    #[cfg(target_os = "linux")]
    return linux::command(
        program,
        toolchain(program, project),
        [
            cargo_configs(project),
            cargo_home_configs(program),
            read.iter().map(|p| real(p)).collect(),
        ]
        .concat(),
        project,
        scratch,
    );
    #[cfg(windows)]
    {
        let launcher = launcher().unwrap_or_default();
        let mut command = svelo_core::command(launcher);
        // Windows' own directories already admit AppContainers (ALL
        // APPLICATION PACKAGES) and refuse new permission entries.
        let system = std::env::var_os("SystemRoot").map(|s| real(Path::new(&s)));
        for dir in toolchain(program, project)
            .into_iter()
            .filter(|d| d.is_dir())
            .filter(|d| !system.as_ref().is_some_and(|s| d.starts_with(s)))
        {
            command.arg("--run").arg(dir);
        }
        for name in ENVIRONMENT {
            command.arg("--env").arg(name);
        }
        for (name, _) in extra_env {
            command.arg("--env").arg(name);
        }
        for dir in read
            .iter()
            .map(|p| real(p))
            .chain(cargo_home_configs(program))
        {
            command.arg("--read").arg(dir);
        }
        command
            .arg("--read")
            .arg(project)
            .arg("--write")
            .arg(scratch)
            .arg("--")
            .arg(program);
        command
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let mut command = svelo_core::command(SANDBOX_EXEC);
        command
            .arg("-p")
            .arg(profile(program, project, scratch, read))
            .arg(program);
        command
    }
}

/// `program` as an absolute path: the sandbox starts no program by name.
/// Symlinks stay as found: rustup's proxies (`rust-analyzer` → `rustup`)
/// pick the tool by the name they are started under.
fn resolve(program: &OsStr) -> PathBuf {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return path.to_path_buf();
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .flat_map(|dir| {
            let plain = dir.join(program);
            let exe = plain.with_extension("exe");
            [plain, exe]
        })
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| path.to_path_buf())
}

/// The real path (`/var` is `/private/var` on macOS; profiles need it).
fn real(path: &Path) -> PathBuf {
    path.canonical().unwrap_or_else(|_| path.to_path_buf())
}

/// Directories the toolchain of `program` lives in: for rust-analyzer
/// rustup's and cargo's programs and sources, and the installation
/// `program` comes from (`…/bin/node` → `…`). Never a directory that holds
/// the project or lies in it: programs from the repository must not start.
fn toolchain(program: &Path, project: &Path) -> Vec<PathBuf> {
    let project = real(project);
    toolchain_for(program, home().as_deref())
        .into_iter()
        .filter(|d| !project.starts_with(d) && !d.starts_with(&project))
        .collect()
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Only rust-analyzer (also a release download such as
/// `rust-analyzer-aarch64-apple-darwin`) needs the Rust toolchain.
fn rust_tool(program: &Path) -> bool {
    program
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("rust-analyzer"))
}

/// `~/.cargo` and `CARGO_HOME`. Never granted whole: `credentials.toml`
/// with the registry tokens lies there.
fn cargo_homes(home: Option<&Path>) -> Vec<PathBuf> {
    home.map(|h| h.join(".cargo"))
        .into_iter()
        .chain(std::env::var_os("CARGO_HOME").map(PathBuf::from))
        .collect()
}

fn toolchain_for(program: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let cargo = cargo_homes(home);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if rust_tool(program) {
        dirs.extend(home.map(|h| h.join(".rustup")));
        dirs.extend(std::env::var_os("RUSTUP_HOME").map(PathBuf::from));
        dirs.extend(
            cargo
                .iter()
                .flat_map(|c| ["bin", "registry", "git"].map(|d| c.join(d))),
        );
    }
    // `/bin/cat` would give `/`: an installation sits at least two levels
    // deep (`/usr` is a system location anyway). `~/bin/node` would give
    // the home directory with its keys, `~/.cargo/bin/rust-analyzer` the
    // cargo home with its tokens: then only the program's directory.
    let home = home.map(real);
    let covers_home = |dir: &Path| home.as_ref().is_some_and(|h| h.starts_with(real(dir)));
    let cargo: Vec<PathBuf> = cargo.iter().map(|c| real(c)).collect();
    if let Some(parent) = program.parent()
        && let Some(install) = parent.parent()
        && install.components().count() > 2
    {
        let dir = if covers_home(install) || cargo.contains(&real(install)) {
            parent
        } else {
            install
        };
        if !covers_home(dir) {
            dirs.push(dir.to_path_buf());
        }
    }
    dirs.into_iter().map(|d| real(&d)).collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
/// System locations tools read and start programs from.
const SYSTEM: [&str; 9] = [
    "/usr",
    "/bin",
    "/sbin",
    "/System",
    "/Library",
    "/opt/homebrew",
    "/private/etc",
    "/private/var/db",
    "/dev",
];

#[cfg(not(any(target_os = "linux", windows)))]
fn subpaths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| format!(" (subpath \"{}\")", quote(p)))
        .collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn quote(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Cargo reads `.cargo/config(.toml)` in every directory above the project
/// (a worktree finds its repository's) and fails when it may not.
#[cfg(not(windows))]
fn cargo_configs(project: &Path) -> Vec<PathBuf> {
    real(project)
        .ancestors()
        .skip(1)
        .flat_map(|dir| [dir.join(".cargo/config"), dir.join(".cargo/config.toml")])
        .filter(|file| file.is_file())
        .collect()
}

/// For rust-analyzer the configuration in cargo's homes, which cargo also
/// fails on when it exists but may not be read; nothing else there.
fn cargo_home_configs(program: &Path) -> Vec<PathBuf> {
    if !rust_tool(program) {
        return Vec::new();
    }
    cargo_homes(home().as_deref())
        .iter()
        .flat_map(|c| [c.join("config"), c.join("config.toml")])
        .filter(|file| file.is_file())
        .map(|file| real(&file))
        .collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
/// Deny everything, then allow: reading the system, the toolchain and the
/// project; writing the scratch directory; starting system and toolchain
/// programs. No network rule is allowed, so there is none.
fn profile(program: &Path, project: &Path, scratch: &Path, read: &[PathBuf]) -> String {
    let system: Vec<PathBuf> = SYSTEM.iter().map(PathBuf::from).collect();
    let tools = [system.clone(), toolchain(program, project)].concat();
    let (project, scratch) = (real(project), real(scratch));
    let configs: String = [cargo_configs(&project), cargo_home_configs(program)]
        .concat()
        .iter()
        .map(|file| format!(" (literal \"{}\")", quote(file)))
        .collect();
    let extra = read.iter().map(|p| real(p)).collect();
    let readable = [tools.clone(), vec![project, scratch.clone()], extra].concat();
    format!(
        "(version 1)\n(deny default)\n(allow process-fork)\n(allow sysctl-read)\n\
         (allow mach-lookup (global-name \"com.apple.system.logger\") \
         (global-name \"com.apple.system.opendirectoryd.libinfo\") \
         (global-name \"com.apple.bsd.dirhelper\"))\n\
         (allow signal (target same-sandbox))\n(allow ipc-posix-shm)\n(allow file-read-metadata)\n\
         (allow file-read* (literal \"/\"){}{configs})\n(allow file-write* (literal \"/dev/null\"){})\n\
         (allow process-exec{})\n",
        subpaths(&readable),
        subpaths(&[scratch]),
        subpaths(&tools),
    )
}

#[cfg(target_os = "linux")]
#[path = "compiler_sandbox_linux.rs"]
mod linux;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use std::net::{TcpListener, UdpSocket};

    struct Dirs {
        project: tempfile::TempDir,
        scratch: tempfile::TempDir,
        secret: tempfile::TempDir,
    }

    fn dirs() -> Dirs {
        let d = Dirs {
            project: tempfile::tempdir().unwrap(),
            scratch: tempfile::tempdir().unwrap(),
            secret: tempfile::tempdir().unwrap(),
        };
        std::fs::write(d.project.path().join("p.txt"), "project").unwrap();
        std::fs::write(d.secret.path().join("s.txt"), "secret").unwrap();
        d
    }

    fn run(d: &Dirs, program: &str, args: &[&str]) -> bool {
        command(OsStr::new(program), d.project.path(), d.scratch.path())
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn confined_tooling_reads_the_project_but_nothing_private() {
        let d = dirs();
        assert!(available());
        let p = d.project.path().join("p.txt");
        assert!(
            run(&d, "/bin/cat", &[p.to_str().unwrap()]),
            "the project is readable"
        );
        let s = d.secret.path().join("s.txt");
        assert!(
            !run(&d, "/bin/cat", &[s.to_str().unwrap()]),
            "other directories are not"
        );
    }

    /// A worktree inside a repository: cargo reads the repository's
    /// `.cargo/config.toml` above the project, and nothing else there.
    #[test]
    fn cargo_configs_above_the_project_are_readable_and_nothing_else_there() {
        let outer = tempfile::tempdir().unwrap();
        std::fs::create_dir(outer.path().join(".cargo")).unwrap();
        let config = outer.path().join(".cargo/config.toml");
        std::fs::write(&config, "[env]\n").unwrap();
        let other = outer.path().join("other.txt");
        std::fs::write(&other, "private").unwrap();
        let project = outer.path().join("worktree");
        std::fs::create_dir(&project).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let cat = |file: &Path| {
            command(OsStr::new("/bin/cat"), &project, scratch.path())
                .arg(file)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        assert!(cat(&config), "cargo's configuration above the project");
        assert!(!cat(&other), "other files above the project");
    }

    /// A compiler outside the project (a configured TypeScript package) is
    /// readable; what lies beside it is not.
    #[test]
    fn extra_read_directories_are_readable_and_nothing_beside_them() {
        let d = dirs();
        let outer = tempfile::tempdir().unwrap();
        let package = outer.path().join("typescript");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(package.join("typescript.js"), "tsc").unwrap();
        std::fs::write(outer.path().join("other.txt"), "private").unwrap();
        let cat = |file: &Path| {
            reading(
                OsStr::new("/bin/cat"),
                d.project.path(),
                d.scratch.path(),
                std::slice::from_ref(&package),
            )
            .arg(file)
            .output()
            .is_ok_and(|o| o.status.success())
        };
        assert!(cat(&package.join("typescript.js")), "the extra directory");
        assert!(!cat(&outer.path().join("other.txt")), "beside it");
    }

    #[test]
    fn confined_tooling_writes_only_its_scratch_directory() {
        let d = dirs();
        let ok = format!("echo x > '{}'", d.scratch.path().join("o").display());
        assert!(run(&d, "/bin/sh", &["-c", &ok]));
        for target in [d.secret.path(), d.project.path()] {
            let bad = format!("echo x > '{}'", target.join("o").display());
            assert!(!run(&d, "/bin/sh", &["-c", &bad]), "{}", target.display());
        }
    }

    #[test]
    fn a_tool_in_the_home_directory_does_not_open_the_home_directory() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let real_home = real(home.path());
        for program in [bin.join("tool"), home.path().join("tool")] {
            let dirs = toolchain_for(&program, Some(home.path()));
            assert!(
                dirs.iter().all(|d| !real_home.starts_with(d)),
                "{} opens {dirs:?}",
                program.display()
            );
        }
        assert!(toolchain_for(&bin.join("tool"), Some(home.path())).contains(&real(&bin)));
    }

    /// rust-analyzer gets cargo's programs and sources, never a cargo home
    /// itself (credentials.toml); other programs get no Rust directory.
    #[test]
    fn only_rust_analyzer_gets_the_rust_toolchain_and_never_cargo_credentials() {
        let home = tempfile::tempdir().unwrap();
        let cargo = home.path().join(".cargo");
        for dir in ["bin", "registry"] {
            std::fs::create_dir_all(cargo.join(dir)).unwrap();
        }
        let credentials = real(&cargo).join("credentials.toml");
        let ra = toolchain_for(&cargo.join("bin/rust-analyzer"), Some(home.path()));
        assert!(ra.contains(&real(&cargo.join("bin"))), "{ra:?}");
        assert!(ra.contains(&real(&cargo.join("registry"))), "{ra:?}");
        assert!(!ra.iter().any(|d| credentials.starts_with(d)), "{ra:?}");
        let node = toolchain_for(Path::new("/opt/node/bin/node"), Some(home.path()));
        let home = real(home.path());
        assert!(!node.iter().any(|d| d.starts_with(&home)), "{node:?}");
    }

    /// The same, confined: a stand-in rust-analyzer lists cargo's registry
    /// but reads no file in the cargo home itself.
    #[test]
    fn confined_rust_analyzer_cannot_read_the_cargo_home() {
        let cargo = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cargo");
        let private = std::fs::read_dir(&cargo).ok().and_then(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .find(|p| p.is_file() && !p.ends_with("config.toml") && !p.ends_with("config"))
        });
        let (Some(private), true) = (private, cargo.join("registry").is_dir()) else {
            eprintln!("no ~/.cargo with registry and a file: nothing to check");
            return;
        };
        let d = dirs();
        let bin = d.secret.path().join("ra/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ra = bin.join("rust-analyzer");
        std::fs::write(&ra, "#!/bin/sh\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&ra, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let run = |args: &[&Path]| {
            command(ra.as_os_str(), d.project.path(), d.scratch.path())
                .args(args)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        assert!(run(&[Path::new("/bin/ls"), &cargo.join("registry")]));
        assert!(
            !run(&[Path::new("/bin/cat"), &private]),
            "{}",
            private.display()
        );
    }

    #[test]
    fn confined_tooling_gets_only_the_allowed_environment() {
        let d = dirs();
        assert!(
            std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            "cargo sets it"
        );
        let out = command(
            OsStr::new("/usr/bin/env"),
            d.project.path(),
            d.scratch.path(),
        )
        .output()
        .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, _)| k)
            .collect();
        assert!(
            names.contains(&"PATH") && names.contains(&"HOME"),
            "{names:?}"
        );
        assert!(!names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    }

    #[test]
    fn confined_tooling_has_no_network_and_runs_no_repository_program() {
        let d = dirs();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        // bash's /dev/tcp and /dev/udp open sockets on macOS and Linux alike.
        let reach = |confined: bool, probe: &str| {
            let mut c = if confined {
                command(OsStr::new("/bin/bash"), d.project.path(), d.scratch.path())
            } else {
                Command::new("/bin/bash")
            };
            c.args(["-c", probe])
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let tcp = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
        assert!(
            reach(false, &tcp),
            "the listener answers outside the sandbox"
        );
        assert!(!reach(true, &tcp), "no network inside");
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let send = format!(
            "echo hi > /dev/udp/127.0.0.1/{}",
            udp.local_addr().unwrap().port()
        );
        let mut buf = [0u8; 16];
        assert!(
            reach(false, &send) && udp.recv(&mut buf).is_ok(),
            "UDP arrives outside"
        );
        reach(true, &send);
        // Linux closes UDP with a network namespace; without unprivileged
        // user namespaces Landlock alone leaves it open (ADR 0007).
        #[cfg(target_os = "linux")]
        let closed = linux::namespaces();
        #[cfg(not(target_os = "linux"))]
        let closed = true;
        assert_eq!(udp.recv(&mut buf).is_err(), closed, "UDP from inside");
        // A script, not a copied system binary: newer macOS kills copied
        // platform binaries by code signing, which would pass for the wrong reason.
        let evil = d.project.path().join("evil");
        std::fs::write(&evil, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&evil, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        assert!(
            Command::new(&evil).status().unwrap().success(),
            "the program starts outside the sandbox"
        );
        assert!(
            !run(&d, evil.to_str().unwrap(), &[]),
            "programs from the project do not start"
        );
    }

    #[test]
    fn node_runs_confined_from_its_own_installation() {
        if Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let d = dirs();
        let script = d.scratch.path().join("read.cjs");
        std::fs::write(
            &script,
            "process.stdout.write(require('fs').readFileSync(process.argv[2], 'utf8'))",
        )
        .unwrap();
        let read = |file: &Path| {
            command(OsStr::new("node"), d.project.path(), d.scratch.path())
                .arg(&script)
                .arg(file)
                .output()
                .unwrap()
        };
        let ok = read(&d.project.path().join("p.txt"));
        assert_eq!(
            String::from_utf8_lossy(&ok.stdout),
            "project",
            "{}",
            String::from_utf8_lossy(&ok.stderr)
        );
        assert!(!read(&d.secret.path().join("s.txt")).status.success());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn landlock_alone_confines_where_namespaces_are_off() {
        let d = dirs();
        assert!(available(), "Landlock is enough to count as confined");
        let cat = Path::new("/bin/cat");
        let read = |file: &Path| {
            linux::command_with(
                cat,
                toolchain(cat, d.project.path()),
                Vec::new(),
                d.project.path(),
                d.scratch.path(),
                false,
            )
            .arg(file)
            .output()
            .is_ok_and(|o| o.status.success())
        };
        assert!(
            read(&d.project.path().join("p.txt")),
            "the project is readable"
        );
        assert!(
            !read(&d.secret.path().join("s.txt")),
            "other directories are not"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn other_processes_stay_closed_on_linux() {
        let d = dirs();
        // The parent's environment through /proc: readable outside, not inside.
        let environ = format!("/proc/{}/environ", std::process::id());
        assert!(
            Command::new("/bin/cat")
                .arg(&environ)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!run(&d, "/bin/cat", &[&environ]));
        assert!(
            run(&d, "/bin/cat", &["/proc/self/status"]),
            "its own /proc stays readable"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const CMD: &str = r"C:\Windows\System32\cmd.exe";

    struct Dirs {
        project: tempfile::TempDir,
        scratch: tempfile::TempDir,
        secret: tempfile::TempDir,
    }

    fn dirs() -> Dirs {
        let d = Dirs {
            project: tempfile::tempdir().unwrap(),
            scratch: tempfile::tempdir().unwrap(),
            secret: tempfile::tempdir().unwrap(),
        };
        std::fs::write(d.project.path().join("p.txt"), "project").unwrap();
        std::fs::write(d.secret.path().join("s.txt"), "secret").unwrap();
        d
    }

    /// `line` holds no quotes: Rust escapes them as `\"`, which cmd.exe
    /// does not read (temporary paths have no spaces).
    fn cmd(d: &Dirs, line: &str) -> std::process::Output {
        // As the real callers do: the test's own directory is not readable inside.
        command(OsStr::new(CMD), d.project.path(), d.scratch.path())
            .current_dir(d.scratch.path())
            .args(["/c", line])
            .output()
            .unwrap()
    }

    #[test]
    fn confined_tooling_gets_only_the_allowed_environment() {
        let d = dirs();
        assert!(
            std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            "cargo sets it"
        );
        let out = cmd(&d, "set");
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, _)| k)
            .collect();
        assert!(
            names.contains(&"PATH") && names.contains(&"SYSTEMROOT"),
            "{names:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    }

    #[test]
    fn confined_tooling_reads_the_project_but_nothing_private() {
        let d = dirs();
        assert!(available(), "svelo-confine.exe is built next to the tests");
        let p = cmd(
            &d,
            &format!("type {}", d.project.path().join("p.txt").display()),
        );
        assert_eq!(
            String::from_utf8_lossy(&p.stdout).trim(),
            "project",
            "{}",
            String::from_utf8_lossy(&p.stderr)
        );
        let s = cmd(
            &d,
            &format!("type {}", d.secret.path().join("s.txt").display()),
        );
        assert!(!String::from_utf8_lossy(&s.stdout).contains("secret"));
    }

    #[test]
    fn confined_tooling_writes_only_its_scratch_directory() {
        let d = dirs();
        cmd(
            &d,
            &format!("echo x> {}", d.scratch.path().join("o").display()),
        );
        assert!(d.scratch.path().join("o").exists());
        for target in [d.secret.path(), d.project.path()] {
            cmd(&d, &format!("echo x> {}", target.join("o").display()));
            assert!(!target.join("o").exists(), "{}", target.display());
        }
    }

    #[test]
    fn confined_tooling_has_no_network_and_runs_no_repository_program() {
        let d = dirs();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let curl = r"C:\Windows\System32\curl.exe";
        let url = format!("http://127.0.0.1:{port}/");
        let open = Command::new(curl)
            .args(["-s", "-m", "5", &url])
            .output()
            .unwrap();
        assert!(
            open.status.success(),
            "the listener answers outside the sandbox"
        );
        let closed = command(OsStr::new(curl), d.project.path(), d.scratch.path())
            .args(["-s", "-m", "5", &url])
            .output()
            .unwrap();
        assert!(!closed.status.success(), "no network inside");
        let evil = d.project.path().join("evil.exe");
        std::fs::copy(r"C:\Windows\System32\whoami.exe", &evil).unwrap();
        let ran = command(evil.as_os_str(), d.project.path(), d.scratch.path())
            .output()
            .unwrap();
        assert!(
            !ran.status.success(),
            "programs from the project do not start"
        );
    }
}
