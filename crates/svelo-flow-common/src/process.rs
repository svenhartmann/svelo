//! Bounded subprocess execution shared by compiler helpers, manifest renderers,
//! and confinement callers (ADR 0009, ADR 0026).
use std::{
    fs,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

/// Why [`wait`] stopped a child before it exited (it is killed then).
#[derive(Debug)]
pub enum Stop {
    Failed(std::io::Error),
    Time,
    Output,
}

/// The exit status of `child`, killed when it runs longer than `time` or one
/// of `outputs` grows past `limit` bytes.
pub fn wait(
    child: &mut Child,
    outputs: &[&Path],
    time: Duration,
    limit: u64,
) -> Result<ExitStatus, Stop> {
    let start = Instant::now();
    loop {
        let stop = match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Err(error) => Stop::Failed(error),
            Ok(None) if start.elapsed() > time => Stop::Time,
            Ok(None)
                if outputs
                    .iter()
                    .any(|p| fs::metadata(p).is_ok_and(|m| m.len() > limit)) =>
            {
                Stop::Output
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(stop);
    }
}

/// Run a helper process with a 120 s and 64 MiB output budget; `hint` tells
/// how to provide a missing toolchain.
pub fn execute(
    command: &mut Command,
    dir: &Path,
    input: Option<&Path>,
    label: &str,
    hint: &str,
) -> Result<Vec<u8>, String> {
    let output = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let error = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    command
        .current_dir(dir)
        .stdout(output.reopen().map_err(|e| e.to_string())?)
        .stderr(error.reopen().map_err(|e| e.to_string())?);
    if let Some(input) = input {
        command.stdin(fs::File::open(input).map_err(|e| e.to_string())?);
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("{label}: {e}. {hint}"))?;
    let outputs = [output.path(), error.path()];
    let status = match wait(
        &mut child,
        &outputs,
        Duration::from_secs(120),
        64 * 1024 * 1024,
    ) {
        Ok(status) => status,
        Err(Stop::Failed(e)) => return Err(e.to_string()),
        Err(_) => return Err(format!("{label}: time/output budget exceeded")),
    };
    if !status.success() {
        use std::io::Read;
        let mut bytes = Vec::new();
        if let Ok(file) = fs::File::open(error.path()) {
            let _ = file.take(16_384).read_to_end(&mut bytes);
        }
        return Err(format!(
            "{label}: {}",
            String::from_utf8_lossy(&bytes)
                .chars()
                .take(4000)
                .collect::<String>()
        ));
    }
    let metadata = fs::metadata(output.path()).map_err(|e| e.to_string())?;
    if metadata.len() > 64 * 1024 * 1024 {
        return Err(format!("{label}: output budget exceeded"));
    }
    fs::read(output.path()).map_err(|e| e.to_string())
}

#[cfg(all(test, unix))]
mod wait_tests {
    use super::*;

    #[test]
    fn wait_stops_children_past_their_time_or_output_budget() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let budget = |script: &str| {
            let mut child = Command::new("/bin/sh")
                .args(["-c", script])
                .stdout(fs::File::create(&out).unwrap())
                .spawn()
                .unwrap();
            let result = wait(&mut child, &[&out], Duration::from_millis(500), 1024);
            (result, child.try_wait().unwrap().is_some())
        };
        let (done, _) = budget("echo hi");
        assert!(done.is_ok_and(|s| s.success()));
        let (slow, ended) = budget("sleep 5");
        assert!(matches!(slow, Err(Stop::Time)) && ended, "{slow:?}");
        // Past the output limit, then quiet (`yes` would fill a small disk).
        let (loud, ended) = budget("head -c 4096 /dev/zero; sleep 5");
        assert!(matches!(loud, Err(Stop::Output)) && ended, "{loud:?}");
    }
}
