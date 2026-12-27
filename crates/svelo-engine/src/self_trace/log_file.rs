//! Plain-text log for error and performance analysis:
//! `<exe dir>/logs/<service>.log`, else the user's log directory when that
//! is not writable (macOS always `~/Library/Logs/Svelo`, so the signed
//! app bundle stays untouched; `SVELO_LOG_DIR` replaces the directory). Holds Svelo's INFO and above (other crates from WARN), every closed span with its duration
//! (`close time.busy=… time.idle=…`) and panics. Rotated at [`MAX_BYTES`];
//! `<service>.1.log` … `.3.log` keep the previous files.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::{self, MakeWriter, format::FmtSpan};

/// Directory instead of the default.
pub const LOG_DIR_ENV: &str = "SVELO_LOG_DIR";
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Extra bytes to write before retrying a rotation that failed (e.g. Windows
/// lock held by another process).
const RETRY_BYTES: u64 = 1024 * 1024;
const KEEP: u32 = 3;

// ponytail: one log per service and process; two instances of the same
// service append to one file and may both rotate it (a line can land in
// `.1.log`). Per-process files if that ever matters.
static LOG: OnceLock<Option<Mutex<Rotating>>> = OnceLock::new();

/// Open the log of `service` (once per process) and log panics into it.
/// Returns the file's path; `None` when the directory is not writable.
pub fn open(service: &str) -> Option<PathBuf> {
    let log = LOG.get_or_init(|| {
        let name = format!("{service}.log");
        let rotating = dirs()
            .into_iter()
            .find_map(|d| Rotating::open(d.join(&name)).ok())?;
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let backtrace = std::backtrace::Backtrace::force_capture();
            let _ = Line.write_all(format!("{} PANIC {info}\n{backtrace}\n", now()).as_bytes());
            previous(info);
        }));
        Some(Mutex::new(rotating))
    });
    Some(log.as_ref()?.lock().ok()?.path.clone())
}

/// The `tracing` layer that writes into the opened log.
pub(crate) fn layer<S>() -> Option<impl tracing_subscriber::Layer<S>>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    LOG.get()?.as_ref()?;
    Some(
        fmt::layer()
            .with_ansi(false)
            .with_thread_names(true)
            .with_span_events(FmtSpan::CLOSE)
            .with_writer(Shared)
            .with_filter(levels()),
    )
}

/// Svelo's own spans and events from INFO, other crates only from WARN:
/// the UI toolkit traces every frame at DEBUG.
fn levels() -> Targets {
    Targets::new()
        .with_target("svelo", Level::INFO)
        .with_default(Level::WARN)
}

/// Where the log may go, in order: `SVELO_LOG_DIR`; else next to the
/// executable, then the user's own log directory when that is not writable
/// (an install under Program Files or /usr).
fn dirs() -> Vec<PathBuf> {
    if let Some(dir) = svelo_core::env::var_os("LOG_DIR").filter(|d| !d.is_empty()) {
        return vec![dir.into()];
    }
    let env = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = env("HOME").or_else(|| env("USERPROFILE"));
    let user = if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Logs/Svelo"))
    } else if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("Svelo/logs"))
    } else {
        env("XDG_STATE_HOME")
            .or_else(|| home.map(|h| h.join(".local/state")))
            .map(|d| d.join("svelo/logs"))
    };
    let beside = (!cfg!(target_os = "macos"))
        .then(|| Some(std::env::current_exe().ok()?.parent()?.join("logs")))
        .flatten();
    beside.into_iter().chain(user).collect()
}

/// Seconds since the epoch: the panic line's timestamp, without a clock crate.
fn now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    format!("unix={:.3}", t.map_or(0.0, |d| d.as_secs_f64()))
}

struct Shared;

impl<'a> MakeWriter<'a> for Shared {
    type Writer = Line;
    fn make_writer(&'a self) -> Line {
        Line
    }
}

/// Writes one formatted line (`fmt` writes each event with one call).
struct Line;

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(Some(log)) = LOG.get() {
            let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
            log.write_line(buf)?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Rotating {
    path: PathBuf,
    file: File,
    len: u64,
    next_rotate: u64,
}

impl Rotating {
    fn open(path: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let len = file.metadata()?.len();
        Ok(Rotating {
            path,
            file,
            len,
            next_rotate: MAX_BYTES,
        })
    }

    fn write_line(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.len > 0 && self.len + buf.len() as u64 > self.next_rotate {
            self.rotate()?;
        }
        self.file.write_all(buf)?;
        self.len += buf.len() as u64;
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Move the active log aside first: if Windows rejects the rename
        // because another process holds the file, existing `.1.log`..`.3.log`
        // stay untouched and we retry after another chunk instead of every line.
        let staged = numbered(&self.path, 0);
        if fs::rename(&self.path, &staged).is_err() {
            self.next_rotate = self.len.saturating_add(RETRY_BYTES);
            return Ok(());
        }
        for n in (1..KEEP).rev() {
            let _ = fs::rename(numbered(&self.path, n), numbered(&self.path, n + 1));
        }
        let _ = fs::rename(&staged, numbered(&self.path, 1));
        *self = Rotating::open(self.path.clone())?;
        Ok(())
    }
}

/// `dir/name.log` → `dir/name.<n>.log`.
fn numbered(path: &Path, n: u32) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem}.{n}.log"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svelo_logs_from_info_other_crates_from_warn() {
        let levels = levels();
        assert!(levels.would_enable("svelo_engine::cache", &Level::INFO));
        assert!(levels.would_enable("winit::window", &Level::WARN));
        assert!(!levels.would_enable("winit::window", &Level::DEBUG));
        assert!(!levels.would_enable("svelo_engine::cache", &Level::DEBUG));
    }

    #[test]
    fn rotation_keeps_three_previous_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let mut log = Rotating::open(path.clone()).unwrap();
        let line = vec![b'x'; (MAX_BYTES / 2) as usize + 1];
        for _ in 0..6 {
            log.write_line(&line).unwrap();
        }
        drop(log);
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["app.1.log", "app.2.log", "app.3.log", "app.log"]);
        assert!(fs::metadata(&path).unwrap().len() <= MAX_BYTES);
    }

    #[test]
    fn failed_rotation_keeps_archived_files_untouched_and_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let mut log = Rotating::open(path.clone()).unwrap();
        fs::write(dir.path().join("app.1.log"), b"first").unwrap();
        fs::write(dir.path().join("app.2.log"), b"second").unwrap();
        // Force `rename(&self.path, _)` to fail, as on a locked Windows file.
        fs::remove_file(&path).unwrap();
        log.len = MAX_BYTES;
        log.rotate().unwrap();
        assert_eq!(
            fs::read(dir.path().join("app.1.log")).unwrap(),
            b"first",
            "existing archives must not be shifted when active log cannot rotate"
        );
        assert_eq!(fs::read(dir.path().join("app.2.log")).unwrap(), b"second");
        assert!(!dir.path().join("app.3.log").exists());
        assert_eq!(log.next_rotate, MAX_BYTES + RETRY_BYTES);
    }
}
