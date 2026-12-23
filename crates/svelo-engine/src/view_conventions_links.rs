//! `navigation_resolves` and `endpoint_called` (ADR 0021 decision 6). Both say
//! "nothing was found", so each is judged only where the extractors read
//! everything it needs; elsewhere it is one info note, never a guess.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use svelo_flow_common::project_files::read_repo_file;

use crate::ui_flow::Sources;
use svelo_core::{
    ANY_METHOD, Call, DiagnosticSeverity, EndpointAccess, Finding, FindingKind, Origin, Ref,
    Severity, Target, UiFlow, UiFlowDiagnostic, join_actions_to_endpoints, path_patterns_match,
};

/// One `convention` error finding, id `view-<rule>:<file>:<subject>`.
pub(super) fn finding(
    rule: &str,
    file: &str,
    line: u32,
    subject: &str,
    message: String,
) -> Finding {
    Finding {
        kind: FindingKind::Convention,
        id: format!("view-{rule}:{file}:{subject}"),
        severity: Severity::Error,
        message: Some(format!("[views] {rule}: {message}")),
        evidence: vec![Ref {
            file: file.to_string(),
            line,
            raw: subject.to_string(),
        }],
        nodes: Vec::new(),
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
    }
}

const UNKNOWN: &str = "(unknown application)";

/// Info-level finding of the `view-conventions:` family: shown by `check`,
/// never failing, never baselined.
fn note(subject: &str, message: String) -> Finding {
    Finding {
        severity: Severity::Info,
        ..finding("conventions", "", 0, subject, message)
    }
}

fn application_of<'a>(flow: &'a UiFlow, origin: &'a Origin) -> &'a str {
    match origin {
        Origin::Screen(id) => (flow.screens.iter())
            .find(|s| &s.id == id)
            .and_then(|s| s.application.as_deref()),
        Origin::AnyScreen { application } => Some(application.as_str()).filter(|a| !a.is_empty()),
    }
    .unwrap_or(UNKNOWN)
}

/// The directory all files of `app` share (empty: the whole repository).
fn app_dir(flow: &UiFlow, app: &str) -> String {
    let screens = (flow.screens.iter())
        .filter(|s| s.application.as_deref().unwrap_or(UNKNOWN) == app)
        .map(|s| s.file.as_str());
    let transitions = (flow.transitions.iter())
        .filter(|t| application_of(flow, &t.from) == app)
        .map(|t| t.file.as_str());
    let actions = (flow.actions.iter())
        .filter(|a| application_of(flow, &a.screen) == app)
        .map(|a| a.file.as_str());
    let mut common: Option<Vec<&str>> = None;
    for file in screens.chain(transitions).chain(actions) {
        let mut dir: Vec<&str> = file.split('/').collect();
        dir.pop();
        common = Some(match common {
            None => dir,
            Some(c) => (c.iter().zip(&dir))
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| *a)
                .collect(),
        });
    }
    common.unwrap_or_default().join("/")
}

/// Gap diagnostics inside `app`'s directory whose text names one of `words`
/// (lower case); navigation-target diagnostics are the findings themselves.
fn gaps<'a>(
    flow: &'a UiFlow,
    app: &str,
    words: &'a [&str],
) -> impl Iterator<Item = &'a UiFlowDiagnostic> {
    let dir = app_dir(flow, app);
    flow.diagnostics.iter().filter(move |d| {
        let message = d.message.to_lowercase();
        d.severity == DiagnosticSeverity::Gap
            && !d.message.starts_with("Navigation target")
            && (dir.is_empty() || d.file.starts_with(&format!("{dir}/")))
            && words.iter().any(|w| message.contains(w))
    })
}

const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;

/// The text of a repository file; `None` for symlinks and unreadable files.
fn source_text(root: &Path, relative: &Path) -> Option<String> {
    let bytes = read_repo_file(root, relative, MAX_SOURCE_BYTES).ok()?;
    String::from_utf8(bytes).ok()
}

/// `<base href>` of the Blazor host page, else the documented default `/`.
fn base_href(root: &Path) -> String {
    const HOSTS: [&str; 3] = ["App.razor", "index.html", "_Host.cshtml"];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !["bin", "obj", "node_modules", ".git", "target"].contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if HOSTS.contains(&name.as_str())
                && let Ok(relative) = path.strip_prefix(root)
                && let Some(text) = source_text(root, relative)
                && let Some(at) = text.find("<base href=\"")
                && let Some(href) = text[at + 12..].split('"').next()
            {
                return format!("{}/", href.trim_end_matches('/'));
            }
        }
    }
    "/".into()
}

/// The path of a navigation target text that is a literal, else `None`: a
/// quoted string, or an unquoted attribute value of that source line; a
/// base-relative path gets `base`.
fn literal(sources: &Sources, file: &str, line: u32, text: &str, base: &str) -> Option<String> {
    let quoted = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    let path = match quoted {
        Some(inner) if !inner.contains('"') => inner,
        Some(_) => return None,
        None => {
            let (dir, below) = sources.source_of(file)?;
            let source = source_text(dir, Path::new(below))?;
            let at = source.lines().nth(line.checked_sub(1)? as usize)?;
            at.contains(&format!("=\"{text}\"")).then_some(text)?
        }
    };
    let shaped = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_alphanumeric() || "/-_.{}:*".contains(c))
        && !path.contains("//");
    shaped.then(|| match path.starts_with('/') {
        true => path.to_string(),
        false => format!("{base}{path}"),
    })
}

/// A generated-client configuration file (NSwag, OpenAPI Generator) in the
/// repository; reaching the file cap counts as found, never as absent.
fn generated_client_config(root: &Path) -> Option<String> {
    const CAP: usize = 20_000;
    let (mut stack, mut seen) = (vec![root.to_path_buf()], 0);
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type();
            if kind.as_ref().is_ok_and(|t| t.is_dir()) {
                if !["bin", "obj", "node_modules", ".git", "target"].contains(&name.as_str()) {
                    stack.push(path);
                }
                continue;
            }
            seen += 1;
            if seen > CAP {
                return Some(format!("(more than {CAP} files, config search incomplete)"));
            }
            if kind.is_ok_and(|t| t.is_file())
                && (name == "nswag.json" || name == "openapitools.json" || name.ends_with(".nswag"))
            {
                return Some(
                    path.strip_prefix(root)
                        .unwrap_or(&path)
                        .display()
                        .to_string(),
                );
            }
        }
    }
    None
}

/// Whether a link to `path` opens the endpoint (a browser sends GET).
fn link_reaches(e: &EndpointAccess, path: &str) -> bool {
    (e.method == "GET" || e.method == ANY_METHOD) && path_patterns_match(&e.path, path)
}

type Misses<'a> = BTreeMap<String, Vec<(&'a UiFlowDiagnostic, String)>>;

/// The literal navigation targets that match no route, by application.
fn misses<'a>(sources: &Sources, flow: &'a UiFlow) -> Misses<'a> {
    let base = base_href(&sources.root);
    let mut misses = Misses::new();
    for d in &flow.diagnostics {
        let Some(rest) = d.message.strip_prefix("Navigation target ") else {
            continue;
        };
        let (app, target) =
            if let Some((t, app)) = rest.split_once(" matches no route of application ") {
                (app.trim_end_matches('.').to_string(), t.to_string())
            } else if let Some((t, _)) = rest.split_once(" is not a route") {
                let Some(path) = literal(sources, &d.file, d.line, t, &base) else {
                    continue;
                };
                let from = (flow.transitions.iter())
                    .find(|tr| tr.file == d.file && tr.line == d.line)
                    .map(|tr| application_of(flow, &tr.from));
                (from.unwrap_or(UNKNOWN).to_string(), path)
            } else {
                continue;
            };
        if !flow.endpoints.iter().any(|e| link_reaches(e, &target)) {
            misses.entry(app).or_default().push((d, target));
        }
    }
    misses
}

pub(super) fn navigation_resolves(sources: &Sources, flow: &UiFlow) -> Vec<Finding> {
    let misses = misses(sources, flow);
    let mut out = Vec::new();
    for (app, found) in misses {
        let routed = (flow.screens.iter())
            .any(|s| s.route.is_some() && s.application.as_deref().unwrap_or(UNKNOWN) == app);
        if routed && gaps(flow, &app, &["route", "screen"]).next().is_none() {
            out.extend(found.iter().map(|(d, target)| {
                finding("navigation_resolves", &d.file, d.line, target, format!(
                    "Navigation target `{target}` matches no screen route of {app}. Fix: point it at an existing route, or add the screen."
                ))
            }));
        } else {
            let n = found.len();
            let s = if n == 1 { "" } else { "s" };
            out.push(note(&format!("navigation_resolves {app}"), format!(
                "navigation_resolves not evaluated for {app}: routes not fully read ({n} literal target{s} unchecked)."
            )));
        }
    }
    out
}

pub(super) fn endpoint_called(sources: &Sources, flow: &UiFlow) -> Vec<Finding> {
    let frontends: BTreeSet<&str> = (flow.screens.iter())
        .map(|s| s.application.as_deref().unwrap_or(UNKNOWN))
        .chain(flow.actions.iter().map(|a| application_of(flow, &a.screen)))
        .collect();
    let mut unread = Vec::new();
    for app in frontends {
        let calls = (flow.actions.iter()).filter(|a| application_of(flow, &a.screen) == app);
        let unresolved = calls
            .filter(|a| matches!(a.call, Call::Unresolved(_)))
            .count();
        let unseen = gaps(flow, app, &["call", "client", "import", "url"]).count();
        let resolved = (flow.actions.iter())
            .filter(|a| {
                application_of(flow, &a.screen) == app && matches!(a.call, Call::Http { .. })
            })
            .count();
        if unresolved + unseen > 0 {
            let n = unresolved + unseen;
            unread.push(format!("{app} has {n} unresolved/unread calls"));
        } else if resolved == 0 {
            unread.push(format!("{app} has 0 resolved calls"));
        }
    }
    let any_http = flow
        .actions
        .iter()
        .any(|a| matches!(a.call, Call::Http { .. }));
    if let (true, Some(marker)) = (!any_http, generated_client_config(&sources.root)) {
        unread.push(format!(
            "{marker} may configure a generated client whose calls were not read"
        ));
    }
    if !unread.is_empty() {
        return vec![note(
            "endpoint_called",
            format!(
                "endpoint_called not evaluated: {}; a caller could be hidden there (generated client, unread URL).",
                unread.join(", ")
            ),
        )];
    }
    if flow.screens.is_empty() && flow.actions.is_empty() {
        return Vec::new();
    }
    let base = base_href(&sources.root);
    let called: BTreeSet<*const EndpointAccess> = join_actions_to_endpoints(flow)
        .into_iter()
        .flat_map(|(_, hits)| hits)
        .map(|e| e as *const _)
        .collect();
    let links: Vec<String> = flow
        .transitions
        .iter()
        .filter_map(|t| match &t.target {
            Target::Unresolved(text) => literal(sources, &t.file, t.line, text, &base),
            Target::Screen(_) => None,
        })
        .collect();
    let reached = |e: &EndpointAccess| {
        called.contains(&(e as *const _)) || links.iter().any(|p| link_reaches(e, p))
    };
    (flow.endpoints.iter()).filter(|e| !reached(e)).map(|e| {
        let subject = format!("{} {}", e.method, e.path);
        finding("endpoint_called", &e.file, e.line, &subject, format!(
            "Endpoint {subject} is called by no action of the frontend. Fix: no reader found a caller; check generated clients, redirects and external callers before removing it."
        ))
    }).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use super::{base_href, generated_client_config};

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn base_href_ignores_a_directory_symlink_out_of_the_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "index.html", "<base href=\"/evil/\" />");
        symlink(outside.path(), root.path().join("linked")).unwrap();
        assert_eq!(base_href(root.path()), "/");
    }

    #[test]
    fn client_config_search_ignores_a_directory_symlink_out_of_the_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "nswag.json", "{}");
        symlink(outside.path(), root.path().join("linked")).unwrap();
        assert_eq!(generated_client_config(root.path()), None);
    }

    /// Entering the link reads the root's files once per level until the OS
    /// refuses the path (32 or 40 links), which passes the 20 000 file cap.
    /// One link per tree only: two would make the walk exponential.
    #[test]
    fn a_directory_symlink_to_itself_or_its_parent_is_not_entered() {
        for (link, target) in [("loop", "."), ("sub/up", "..")] {
            let root = tempfile::tempdir().unwrap();
            for i in 0..1_000 {
                write(root.path(), &format!("f{i}.txt"), "");
            }
            std::fs::create_dir_all(root.path().join("sub")).unwrap();
            symlink(target, root.path().join(link)).unwrap();
            let found = generated_client_config(root.path());
            assert_eq!(found, None, "{link} -> {target} was entered");
        }
    }
}

#[cfg(all(test, unix))]
mod file_symlink_tests {
    use std::os::unix::fs::symlink;

    use super::{Sources, base_href, generated_client_config, literal};
    use svelo_flow_common::extract_ctx::ExtractContext;

    /// A root whose file `name` is a symlink to one with `content` outside it.
    fn linked(name: &str, content: &str) -> (tempfile::TempDir, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join(name), content).unwrap();
        symlink(outside.path().join(name), root.path().join(name)).unwrap();
        (root, outside)
    }

    #[test]
    fn base_href_ignores_a_file_symlink_out_of_the_root() {
        let (root, _outside) = linked("index.html", "<base href=\"/evil/\" />");
        assert_eq!(base_href(root.path()), "/");
    }

    #[test]
    fn client_config_search_ignores_a_file_symlink() {
        let (root, _outside) = linked("nswag.json", "{}");
        assert_eq!(generated_client_config(root.path()), None);
    }

    #[test]
    fn literal_does_not_read_a_source_symlinked_out_of_the_root() {
        let (root, _outside) = linked("Page.razor", "<a href=\"orders\">");
        let config = svelo_core::Config::default();
        let ctx = ExtractContext::new(root.path(), &config);
        let found = literal(&Sources::new(&ctx), "Page.razor", 1, "orders", "/");
        assert_eq!(found, None);
    }
}
