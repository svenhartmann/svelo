//! Pins what the shared React/Vue scan steps do; the readers' own tests do not reach these branches.
use crate::scan::{MAX_FILES, Scanned, element_text, fetch_call, method_opens, read_sources};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svelo_core::Call;

struct Fake {
    name: String,
    files: BTreeMap<String, String>,
}

impl Scanned for Fake {
    fn name(&self) -> &str {
        &self.name
    }
    fn files_mut(&mut self) -> &mut BTreeMap<String, String> {
        &mut self.files
    }
}

#[test]
fn a_full_application_reports_the_cap_once_and_reads_no_more() {
    let files = (0..MAX_FILES).map(|i| (format!("f{i}.ts"), String::new()));
    let mut apps = BTreeMap::from([(
        String::new(),
        Fake {
            name: "shop".into(),
            files: files.collect(),
        },
    )]);
    let sources = vec!["x.ts".to_string(), "y.ts".to_string()];
    let mut out = Vec::new();
    read_sources(
        "Vue",
        Path::new("/nonexistent"),
        &mut apps,
        sources,
        &mut out,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].file, "x.ts");
    assert_eq!(
        out[0].message,
        "Vue scan of shop stopped after 5000 source files; later files are unknown."
    );
    assert_eq!(apps[""].files.len(), MAX_FILES);
}

#[test]
fn element_text_drops_nested_tags_and_expressions() {
    assert_eq!(
        element_text("  Sign <b>x {a} in  ").as_deref(),
        Some("Sign x in")
    );
    assert_eq!(element_text("<i> {name}</button>"), None);
    assert_eq!(element_text("Go</a> more").as_deref(), Some("Go"));
}

#[test]
fn method_opens_finds_push_and_replace_on_the_given_objects_only() {
    let text = "r.push('/a'); r.replace ('/b'); r.pop('/c'); q.push('/d');";
    let objs = BTreeSet::from(["r".to_string()]);
    let opens: Vec<usize> = method_opens(text, &objs)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(opens, vec![0, 14]);
}

#[test]
fn fetch_call_reads_url_and_method() {
    let text = "fetch('/api/x', { method: 'POST' })";
    let (url, found) = fetch_call(text, 5);
    assert_eq!(url.source(text), "'/api/x'");
    match found {
        Ok(Call::Http { method, path }) => {
            assert_eq!((method.as_str(), path.as_str()), ("POST", "/api/x"))
        }
        other => panic!("{other:?}"),
    }
    let (_, found) = fetch_call("fetch('/api/y')", 5);
    assert!(matches!(found, Ok(Call::Http { ref method, .. }) if method == "GET"));
}
