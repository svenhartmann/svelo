//! `svelo ui-flow open|replay` (ADR 0021, decision 7): open a screen of
//! the locally running application by URL, or write (and on request run) a
//! Playwright test that replays the view's click path to it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use clap::Subcommand;
use serde_json::Value;
use svelo_engine::core::{Assignment, Config, Screen, UiFlow};
use svelo_engine::ui_flow_replay::{
    KEYCHAIN_PASSWORD_ENV, base_url_is_loopback, find_screens, path_to, playwright_script, url_for,
};

use crate::output::{EXIT_FOUND, EXIT_OK, EXIT_USAGE, analysis_error, usage};

#[derive(Subcommand)]
pub(crate) enum UiFlowAction {
    /// Print a screen's local URL ([views.run.<app>] base_url + route) and open it.
    Open {
        /// Screen id, name or route.
        screen: String,
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Route parameter value (repeatable), e.g. `--param id=4711`.
        #[arg(long = "param", value_name = "KEY=VALUE")]
        params: Vec<String>,
        /// Only print the URL, do not open a browser.
        #[arg(long)]
        print: bool,
    },
    /// Write a Playwright test that replays the shortest click path to a screen.
    Replay {
        /// Screen id, name or route.
        screen: String,
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Sign in as this role's test user from [views.run.<app>.users.<role>].
        #[arg(long, value_name = "ROLE", conflicts_with = "anonymous")]
        role: Option<String>,
        /// Replay without signing in (the default without --role).
        #[arg(long)]
        anonymous: bool,
        /// Script file; default: a file in the system temp directory.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Run the script with `npx playwright test` and report every step.
        #[arg(long)]
        run: bool,
    },
    /// List the roles, permissions and policies the project defines, with file:line.
    Roles {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
    },
    /// Permission matrix: screens/endpoints by role, each cell allowed, denied or unknown.
    ///
    /// `--format table` (default), `json` or `csv`. Columns are anonymous,
    /// signed in and the roles the code defines.
    Matrix {
        #[arg(value_name = "PFAD")]
        path: Option<PathBuf>,
        /// Which rows to list.
        #[arg(long, value_enum, default_value = "both")]
        kind: MatrixKindArg,
    },
}

#[derive(Copy, Clone, clap::ValueEnum)]
pub(crate) enum MatrixKindArg {
    Screens,
    Endpoints,
    Both,
}

impl UiFlowAction {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Open { path, .. }
            | Self::Replay { path, .. }
            | Self::Roles { path }
            | Self::Matrix { path, .. } => path.as_deref(),
        }
    }
}

pub(crate) fn run(config_file: Option<&Path>, root: &Path, action: &UiFlowAction) -> i32 {
    let config = match svelo_engine::load_config(config_file, root) {
        Ok(loaded) => loaded.config,
        Err(error) => return analysis_error(error),
    };
    let mut ctx = svelo_engine::extract_ctx::ExtractContext::new(root, &config);
    ctx.config_file = config_file.map(|f| f.display().to_string());
    let flow = match svelo_engine::ui_flow::analyze_with(&ctx) {
        Ok(flow) => flow,
        Err(error) => return analysis_error(error),
    };
    let (UiFlowAction::Open { screen, .. } | UiFlowAction::Replay { screen, .. }) = action else {
        unreachable!("ui_flow_cmd::action dispatches `ui-flow roles|matrix`");
    };
    let screen = match pick(&flow, screen) {
        Ok(screen) => screen,
        Err(code) => return code,
    };
    match action {
        UiFlowAction::Open { params, print, .. } => open(&flow, screen, &config, params, *print),
        UiFlowAction::Replay { role, out, run, .. } => replay(
            &flow,
            screen,
            &config,
            role.as_deref(),
            out.as_deref(),
            *run,
        ),
        UiFlowAction::Roles { .. } | UiFlowAction::Matrix { .. } => unreachable!("handled above"),
    }
}

/// The one screen `query` names; none or several are a usage error.
pub(crate) fn pick<'a>(flow: &'a UiFlow, query: &str) -> Result<&'a Screen, i32> {
    match find_screens(flow, query)[..] {
        [screen] => Ok(screen),
        [] => Err(usage(format!("no screen with id, name or route {query}"))),
        ref several => {
            eprintln!("svelo: usage error: {query} names several screens:");
            for s in several {
                let route = s.route.as_deref().unwrap_or("-");
                eprintln!("  {} · {route} · {}:{}", s.id, s.file, s.line);
            }
            Err(EXIT_USAGE)
        }
    }
}

/// Reject anything other than a clean `http://` or `https://` URL with a
/// non-empty host and no whitespace or control characters.
pub(crate) fn validate_http_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("refusing URL containing whitespace or control characters".into());
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| format!("refusing non-HTTP(S) URL `{url}`"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() || authority.contains('@') {
        return Err(format!("refusing URL with invalid host `{url}`"));
    }
    Ok(())
}

pub(crate) fn open(
    flow: &UiFlow,
    screen: &Screen,
    config: &Config,
    params: &[String],
    print: bool,
) -> i32 {
    let mut values = BTreeMap::new();
    for param in params {
        let Some((key, value)) = param.split_once('=') else {
            return usage(format!("--param {param}: expected KEY=VALUE"));
        };
        values.insert(key.to_string(), value.to_string());
    }
    let url = match url_for(flow, &screen.id, config, &values) {
        Ok(url) => url,
        Err(why) => return usage(why),
    };
    if let Err(why) = validate_http_url(&url) {
        return usage(why);
    }
    outln!("{url}");
    if print {
        return EXIT_OK;
    }
    // Never invoke `cmd /C start` on Windows (`&` / `|` inject commands).
    // `validate_http_url` guarantees `http://` or `https://` without control/whitespace chars.
    let opener = if cfg!(target_os = "macos") {
        Process::new("open").args(["--", &url]).status()
    } else if cfg!(windows) {
        Process::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .status()
    } else {
        Process::new("xdg-open").arg(&url).status()
    };
    match opener {
        Ok(status) if status.success() => EXIT_OK,
        Ok(status) => analysis_error(format!("the browser opener ended with {status}")),
        Err(error) => analysis_error(format!("cannot start the browser opener: {error}")),
    }
}

/// Private per-run `<temp>/svelo-replay-<pid>-<nanos>/<screen name>.spec.ts` (mode 0700 on Unix).
pub(crate) fn default_file(screen: &Screen) -> std::io::Result<PathBuf> {
    let name: String = (screen.name.chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("svelo-replay-{}-{:x}", std::process::id(), nanos));
    std::fs::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir.join(format!("{name}.spec.ts")))
}

pub(crate) fn replay(
    flow: &UiFlow,
    screen: &Screen,
    config: &Config,
    role: Option<&str>,
    out: Option<&Path>,
    run: bool,
) -> i32 {
    let (file, create_new) = match out {
        Some(path) => (path.to_path_buf(), false),
        None => match default_file(screen) {
            Ok(path) => (path, true),
            Err(error) => return analysis_error(format!("cannot create replay temp dir: {error}")),
        },
    };
    let file = file.as_path();
    let assignment = Assignment {
        authenticated: role.is_some(),
        roles: role.into_iter().map(String::from).collect(),
        ..Assignment::default()
    };
    let who = role.map_or("anonymous".into(), |r| format!("role {r}"));
    let Some(path) = path_to(flow, &screen.id, &assignment) else {
        eprintln!(
            "svelo: no known path to {} for {who}; `svelo ui-flow` with --role or --anonymous says why",
            screen.id
        );
        return EXIT_FOUND;
    };
    let script = match playwright_script(flow, &screen.id, &path, config, role) {
        Ok(script) => script,
        Err(why) => return usage(why),
    };
    let written = write_script(file, &script, create_new);
    if let Err(error) = written {
        return analysis_error(format!("{}: {error}", file.display()));
    }
    let direct = path.iter().filter(|t| t.trigger.is_none()).count();
    outln!(
        "Wrote {} · {} steps to {} for {who} · {direct} without trigger (direct navigation, weaker evidence)",
        file.display(),
        path.len(),
        screen.name
    );
    if !run {
        return EXIT_OK;
    }
    run_as(file, config, screen, role)
}

/// `--run`: signs in on this machine only, the base URL may come from an untrusted repository.
pub(crate) fn run_as(file: &Path, config: &Config, screen: &Screen, role: Option<&str>) -> i32 {
    if role.is_some() && !base_url_is_loopback(config, screen) {
        return usage(
            "--run signs in on a loopback base_url only (localhost, 127.x.x.x, [::1]); \
             the script is written and can be run by hand",
        );
    }
    let keychain = role
        .and_then(|r| {
            config
                .views
                .run
                .get(screen.application.as_deref().unwrap_or(""))?
                .users
                .get(r)
        })
        .and_then(|user| user.password_keychain.as_deref());
    run_playwright(file, keychain)
}

/// Writes the generated script, refusing pre-existing files/symlinks when `create_new` is set.
pub(crate) fn write_script(file: &Path, script: &str, create_new: bool) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if create_new {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(file)?.write_all(script.as_bytes())
    } else {
        std::fs::write(file, script)
    }
}

/// The password stored under `service` in the macOS keychain.
fn keychain_password(service: &str) -> Result<String, String> {
    if !cfg!(target_os = "macos") {
        return Err("password_keychain is read on macOS only; use password_env".into());
    }
    let output = Process::new("security")
        .args(["find-generic-password", "-s", service, "-w"])
        .output()
        .map_err(|error| format!("cannot run security: {error}"))?;
    if !output.status.success() {
        return Err(format!("no keychain entry for service {service}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .to_string())
}

/// Runs the script with Playwright's JSON reporter and prints every step;
/// a failed step is a finding: view and application disagree.
fn run_playwright(file: &Path, keychain: Option<&str>) -> i32 {
    let npx_found = Process::new("npx").arg("--version").output();
    if !npx_found.is_ok_and(|o| o.status.success()) {
        return analysis_error("--run needs npx (Node.js) on PATH; the script is written");
    }
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return analysis_error(format!("{}: not a file path", file.display()));
    };
    let mut command = Process::new("npx");
    command
        .args(["playwright", "test", "--reporter=json"])
        .arg(name)
        .current_dir(dir);
    if let Some(service) = keychain {
        match keychain_password(service) {
            Ok(password) => command.env(KEYCHAIN_PASSWORD_ENV, password),
            Err(why) => return analysis_error(why),
        };
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => return analysis_error(format!("cannot run npx playwright: {error}")),
    };
    let Ok(report) = serde_json::from_slice::<Value>(&output.stdout) else {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return analysis_error("playwright wrote no JSON report");
    };
    let failed = print_steps(&report);
    if failed || !output.status.success() {
        EXIT_FOUND
    } else {
        EXIT_OK
    }
}

/// Every result's `test.step`s from Playwright's JSON report; true when one failed.
pub(crate) fn print_steps(report: &Value) -> bool {
    let mut failed = false;
    let mut suites: Vec<&Value> = report["suites"].as_array().into_iter().flatten().collect();
    while let Some(suite) = suites.pop() {
        suites.extend(suite["suites"].as_array().into_iter().flatten());
        let specs = suite["specs"].as_array().into_iter().flatten();
        let tests = specs.flat_map(|s| s["tests"].as_array().into_iter().flatten());
        for result in tests.flat_map(|t| t["results"].as_array().into_iter().flatten()) {
            failed |= print_result(result);
        }
    }
    failed
}

/// One test result's steps; true when it did not pass.
pub(crate) fn print_result(result: &Value) -> bool {
    let first_line = |v: &Value| {
        v.as_str()
            .and_then(|m| m.lines().next())
            .unwrap_or("")
            .to_string()
    };
    let mut step_failed = false;
    for step in result["steps"].as_array().into_iter().flatten() {
        let title = step["title"].as_str().unwrap_or("?");
        if step["error"].is_null() {
            outln!("passed: {title}");
            continue;
        }
        step_failed = true;
        outln!("failed: {title}");
        let why = first_line(&step["error"]["message"]);
        outln!("finding: view and application disagree at {title}: {why}");
    }
    let passed = result["status"] == "passed";
    if !step_failed && !passed {
        outln!(
            "failed before the replay: {}",
            first_line(&result["error"]["message"])
        );
    }
    step_failed || !passed
}
