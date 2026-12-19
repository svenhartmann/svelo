//! Scan steps the React and Vue readers share: the same rule in both, nothing framework specific.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::{AccessState, Call, Screen, ScreenKind, UiFlowDiagnostic};
use svelo_flow_common::extract_ctx::{gap as diag, read_source as read};
use svelo_flow_common::lang_ts::*;
use svelo_flow_common::lang_ts_http::*;

pub(crate) const MAX_FILES: usize = 5_000;

/// An application whose sources are read file by file.
pub(crate) trait Scanned {
    fn name(&self) -> &str;
    fn files_mut(&mut self) -> &mut BTreeMap<String, String>;
}

/// Reads each source into the deepest application holding it; `framework` names it in the cap message.
pub(crate) fn read_sources<A: Scanned>(
    framework: &str,
    root: &Path,
    apps: &mut BTreeMap<String, A>,
    sources: Vec<String>,
    out: &mut Vec<UiFlowDiagnostic>,
) {
    let mut capped = BTreeSet::new();
    for rel in sources {
        let Some(dir) = apps
            .keys()
            .filter(|d| d.is_empty() || rel.starts_with(&format!("{d}/")))
            .max_by_key(|d| d.len())
            .cloned()
        else {
            // A source outside every application of this framework is another reader's input: no gap.
            continue;
        };
        let app = apps.get_mut(&dir).expect("key from the map");
        if app.files_mut().len() >= MAX_FILES {
            if capped.insert(dir) {
                let message = format!(
                    "{framework} scan of {} stopped after {MAX_FILES} source files; later files are unknown.",
                    app.name()
                );
                diag(out, &rel, 0, message);
            }
            continue;
        }
        match read(root, &rel) {
            Ok(text) => {
                app.files_mut().insert(rel, text);
            }
            Err(message) => diag(out, &rel, 0, message),
        }
    }
}

/// A routed page of `application`, access not yet declared.
pub(crate) fn page_screen(
    application: &str,
    route: String,
    name: String,
    file: &str,
    line: u32,
    source: &str,
) -> Screen {
    Screen {
        weak: false,
        id: format!("{application}:{route}"),
        name,
        kind: ScreenKind::Page,
        route: Some(route),
        application: Some(application.to_string()),
        file: file.into(),
        line,
        access: AccessState::Undeclared,
        source: source.into(),
    }
}

/// The text of an element's body up to the first `</`, without nested tags and `{…}` expressions.
pub(crate) fn element_text(inner: &str) -> Option<String> {
    let inner = &inner[..inner.find("</").unwrap_or(inner.len())];
    let mut label = String::new();
    let (mut in_tag, mut braces) = (false, 0usize);
    for c in inner.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            '{' => braces += 1,
            '}' => braces = braces.saturating_sub(1),
            c if !in_tag && braces == 0 => label.push(c),
            _ => {}
        }
    }
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    (!label.is_empty()).then_some(label)
}

/// `(position of the name, position of "(")` of every `obj.push(` / `obj.replace(` call.
pub(crate) fn method_opens(text: &str, objs: &BTreeSet<String>) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut opens = Vec::new();
    for o in objs {
        for pos in words(text, o) {
            let rest = &text[pos + o.len()..];
            let Some(m) = [".push", ".replace"]
                .into_iter()
                .find(|m| rest.starts_with(m))
            else {
                continue;
            };
            let j = skip_ws(b, pos + o.len() + m.len());
            if b.get(j) == Some(&b'(') {
                opens.push((pos, j));
            }
        }
    }
    opens
}

/// The URL argument and the resolved call of a `fetch(url, init)` whose `(` is at `open`.
pub(crate) fn fetch_call(text: &str, open: usize) -> (Item, Result<Call, String>) {
    let mut p = Parser {
        s: text,
        i: open + 1,
    };
    let url = p.value(0);
    p.ws();
    let init = (p.peek() == b',').then(|| {
        p.i += 1;
        p.value(0)
    });
    let found = http_call(fetch_method(text, init.as_ref()), url.value.literal(), None);
    (url, found)
}
