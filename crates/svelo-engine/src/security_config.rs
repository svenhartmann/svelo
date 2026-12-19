//! Static scan for connection strings with literal credentials. A finding names
//! rule, file, line and form; the value and the user name are never kept.
use serde::{Deserialize, Serialize};
use std::path::Path;
use svelo_core::ServiceTopology;
use svelo_flow_common::project_files::read_repo_file;
use svelo_flow_common::support::{Discovery, relative, test_path};

/// A connection string with literal credentials. Never carries the value or the user name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigurationFinding {
    pub rule: String,
    pub severity: String,
    pub file: String,
    pub line: u32,
    /// Form of the credential: `Password`, `Pwd`, `password` (JDBC) or `userinfo` (URL).
    pub key: String,
    pub engine: Option<String>,
}

pub(crate) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_FILES: usize = 2048;
const VALUE_WINDOW: usize = 512;
const RULE: &str = "hardcoded-connection-credentials";
const SOURCES: [&str; 8] = ["cs", "java", "kt", "py", "ts", "js", "go", "php"];
/// Keys that make `Password=` part of a connection string and not prose.
const SERVER_KEYS: [&str; 7] = [
    "server=",
    "data source=",
    "host=",
    "user id=",
    "uid=",
    "initial catalog=",
    "database=",
];
/// Datastore URL schemes (same set as the service datastore reader).
const SCHEMES: [(&str, &str); 10] = [
    ("postgres", "postgresql"),
    ("postgresql", "postgresql"),
    ("mysql", "mysql"),
    ("mariadb", "mariadb"),
    ("mongodb", "mongodb"),
    ("mongodb+srv", "mongodb"),
    ("redis", "redis"),
    ("rediss", "redis"),
    ("sqlserver", "sqlserver"),
    ("mssql", "sqlserver"),
];

/// Findings and diagnostics of one static pass over the project files.
pub(crate) fn scan(root: &Path) -> (Vec<ConfigurationFinding>, Vec<String>) {
    let mut topology = ServiceTopology::default();
    let discovery = match Discovery::new(root, &mut topology) {
        Ok(discovery) => discovery,
        Err(err) => {
            return (
                Vec::new(),
                vec![format!("Configuration scan skipped: {err}")],
            );
        }
    };
    let mut diagnostics: Vec<String> = topology
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.file, d.message))
        .collect();
    let mut findings = Vec::new();
    let (mut files, mut total) = (0usize, 0usize);
    for entry in discovery.walk(root).flatten() {
        let rel = relative(root, entry.path());
        if !entry.file_type().is_some_and(|t| t.is_file()) || !wanted(&rel) || test_path(&rel) {
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            diagnostics.push(format!(
                "Configuration scan stopped after {MAX_FILES} files."
            ));
            break;
        }
        let Ok(bytes) = read_repo_file(root, Path::new(&rel), MAX_FILE_BYTES) else {
            diagnostics.push(format!(
                "Configuration file not read (larger than 8 MiB, not a regular file or unreadable): {rel}"
            ));
            continue;
        };
        total += bytes.len();
        if total > MAX_INPUT_BYTES {
            diagnostics.push("Configuration scan stopped: inputs exceeded 64 MiB.".into());
            break;
        }
        file_findings(&rel, &String::from_utf8_lossy(&bytes), &mut findings);
    }
    findings.sort_by(|a, b| (&a.file, a.line, &a.key).cmp(&(&b.file, b.line, &b.key)));
    (findings, diagnostics)
}

fn wanted(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    let ext = name.rsplit('.').next().unwrap_or("");
    name.starts_with(".env")
        || matches!(name.as_str(), "web.config" | "app.config")
        || (ext == "json" && name.starts_with("appsettings"))
        || (ext == "properties" && name.starts_with("application"))
        || matches!(ext, "yml" | "yaml")
        || SOURCES.contains(&ext)
}

fn file_findings(rel: &str, text: &str, out: &mut Vec<ConfigurationFinding>) {
    for (index, line) in text.lines().enumerate() {
        for (key, engine) in line_forms(line) {
            out.push(ConfigurationFinding {
                rule: RULE.into(),
                severity: "high".into(),
                file: rel.into(),
                line: index as u32 + 1,
                key,
                engine,
            });
        }
    }
}

/// Form and engine of every credential literal on one line.
fn line_forms(line: &str) -> Vec<(String, Option<String>)> {
    // ASCII lowering keeps byte offsets, so `lower` indexes `line`.
    let lower = line.to_ascii_lowercase();
    let mut forms = parameter_forms(line, &lower);
    forms.extend(url_forms(line, &lower));
    forms
}

/// `Password=` / `Pwd=` inside an ADO.NET or JDBC connection string.
fn parameter_forms(line: &str, lower: &str) -> Vec<(String, Option<String>)> {
    let jdbc = lower.contains("jdbc:");
    if !jdbc && !SERVER_KEYS.iter().any(|key| lower.contains(key)) {
        return Vec::new();
    }
    let engine = jdbc.then(|| jdbc_engine(lower)).flatten();
    ["password=", "pwd="]
        .iter()
        .filter(|key| literal_parameter(line, lower, key))
        .map(|key| {
            let form = match (jdbc, *key) {
                (true, _) => "password",
                (false, "pwd=") => "Pwd",
                _ => "Password",
            };
            (form.to_string(), engine.clone())
        })
        .collect()
}

fn literal_parameter(line: &str, lower: &str, key: &str) -> bool {
    lower.match_indices(key).any(|(at, _)| {
        let before_ok = lower[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        before_ok && !placeholder(parameter_value(&line[at + key.len()..]))
    })
}

/// The value up to its terminator. Longer than `VALUE_WINDOW` bytes it is judged on
/// its first bytes, so one match never scans the rest of the line.
fn parameter_value(value: &str) -> &str {
    let mut window = value.len().min(VALUE_WINDOW);
    while !value.is_char_boundary(window) {
        window -= 1;
    }
    let value = &value[..window];
    let end = value
        .find(|c: char| matches!(c, ';' | '&' | '"' | '\'' | ',') || c.is_whitespace())
        .unwrap_or(value.len());
    &value[..end]
}

fn jdbc_engine(lower: &str) -> Option<String> {
    let tail = &lower[lower.find("jdbc:")? + 5..];
    scheme_engine(tail.split(':').next()?)
}

/// `scheme://user:password@host` for a datastore scheme.
fn url_forms(line: &str, lower: &str) -> Vec<(String, Option<String>)> {
    let mut forms = Vec::new();
    for (at, _) in lower.match_indices("://") {
        let scheme_start = lower[..at]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '+'))
            .map_or(0, |i| i + 1);
        let Some(engine) = scheme_engine(&lower[scheme_start..at]) else {
            continue;
        };
        let rest = &line[at + 3..];
        let end = rest
            .find(|c: char| matches!(c, '/' | '?' | '"' | '\'') || c.is_whitespace())
            .unwrap_or(rest.len());
        let Some((userinfo, _)) = rest[..end].rsplit_once('@') else {
            continue;
        };
        if userinfo
            .split_once(':')
            .is_some_and(|(_, pass)| !placeholder(pass))
        {
            forms.push(("userinfo".to_string(), Some(engine)));
        }
    }
    forms
}

fn scheme_engine(scheme: &str) -> Option<String> {
    SCHEMES
        .iter()
        .find(|(name, _)| *name == scheme)
        .map(|(_, engine)| (*engine).to_string())
}

/// Not a literal: empty, only `*`, or a variable reference.
fn placeholder(value: &str) -> bool {
    value.chars().all(|c| c == '*')
        || value.contains("${")
        || value.starts_with("{{")
        || value.starts_with("$(")
        || value.starts_with('<')
        || (value.len() > 1 && value.starts_with('%') && value.ends_with('%'))
}
