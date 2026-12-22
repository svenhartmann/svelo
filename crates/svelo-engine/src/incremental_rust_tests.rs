//! `check --changed` must see the same Rust edges as the full check (R4).
//!
//! A `**` -> `**` dependency rule turns every file edge into one finding, so the
//! public result shows the edge set: base - resolved + new == full check.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use svelo_core::{DependencyRule, Finding, FindingKind, Severity};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::config::{LoadedConfig, load_config};
use crate::effective::{analyze_run_quiet, effective_run};
use crate::incremental_check::{
    IncrementalCheckOptions, IncrementalCheckResult, IncrementalStatus, check_changed_files,
};
use crate::pipeline::Level;

pub(super) type Edges = BTreeSet<(String, String)>;

const A: &str = "crates/app/src/a.rs";

pub(super) struct Repo {
    pub(super) _tmp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) loaded: LoadedConfig,
    pub(super) base: Edges,
}

pub(super) fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, content).expect("write");
}

pub(super) fn package(root: &Path, dir: &str, name: &str, deps: &str, files: &[(&str, &str)]) {
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{deps}"
    );
    write(root, &format!("crates/{dir}/Cargo.toml"), &manifest);
    for (file, content) in files {
        write(root, &format!("crates/{dir}/src/{file}"), content);
    }
}

pub(super) fn edges_of(findings: &[Finding]) -> Edges {
    findings
        .iter()
        .filter(|f| f.kind == FindingKind::DependencyRule)
        // `nodes` is sorted; only the message "probe (from → to)" keeps the direction.
        .map(|f| {
            let message = f.message.as_deref().expect("rule message");
            let (from, to) = message
                .trim_start_matches(|c| c != '(')
                .trim_matches(['(', ')'])
                .split_once(" → ")
                .expect("from → to");
            (from.to_owned(), to.to_owned())
        })
        .collect()
}

pub(super) fn has_edge(edges: &Edges, from: &str, to: &str) -> bool {
    edges
        .iter()
        .any(|(f, t)| f.ends_with(from) && t.ends_with(to))
}

/// Workspace with `a.rs` holding `a_rs`; the cache is warm on return.
pub(super) fn repo(a_rs: &str) -> Repo {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("repo");
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n",
    );
    package(
        &root,
        "app",
        "my-app",
        "my-infra = { path = \"../infra\" }\nstore = { path = \"../persist\", package = \"my-store\" }\ntwin = { path = \"../twin-one\" }\n",
        &[
            ("lib.rs", "pub mod a;\npub mod b;\npub mod c;\npub mod d;\n"),
            ("a.rs", a_rs),
            ("b.rs", "pub struct X;\npub fn run() {}\n"),
            ("c.rs", "pub struct Y;\n"),
            ("d.rs", "pub fn run() {}\n"),
        ],
    );
    package(
        &root,
        "infra",
        "my-infra",
        "",
        &[
            ("lib.rs", "pub mod db;\n"),
            ("db.rs", "pub struct Pool;\npub fn connect() {}\n"),
        ],
    );
    package(
        &root,
        "persist",
        "my-store",
        "",
        &[
            ("lib.rs", "pub mod sql;\n"),
            ("sql.rs", "pub struct Query;\n"),
        ],
    );
    for dir in ["twin-one", "twin-two"] {
        package(&root, dir, "twin", "", &[("lib.rs", "pub struct T;\n")]);
    }
    let mut loaded = load_config(None, &root).expect("load_config");
    loaded.config.derive_layers = false;
    loaded.config.dependency_rules = vec![DependencyRule {
        name: "every-edge".into(),
        from: vec!["**".into()],
        to: vec!["**".into()],
        severity: Severity::Error,
        message: "probe".into(),
    }];
    let warm = analyze_run_quiet(&root, &loaded, Level::Module).expect("warm cache");
    let base = edges_of(&warm.report.findings);
    Repo {
        _tmp: tmp,
        root,
        loaded,
        base,
    }
}

impl Repo {
    pub(super) fn check(&self, changed: &[&str]) -> IncrementalCheckResult {
        let changed: Vec<PathBuf> = changed.iter().map(PathBuf::from).collect();
        let options = IncrementalCheckOptions {
            budget_ms: None,
            allow_full_fallback: false,
        };
        let result = check_changed_files(&self.root, &self.loaded, &changed, &options)
            .expect("incremental check");
        assert_eq!(result.scope, "incremental_imports_only");
        result
    }

    /// Run both checks and require the same edge set; returns that set.
    pub(super) fn assert_matches_full(&self, changed: &[&str]) -> Edges {
        let result = self.check(changed);
        let full = effective_run(&self.root, &self.loaded, Level::Module).expect("full check");
        let expected = edges_of(&full.report.findings);
        let mut actual = self.base.clone();
        for gone in edges_of(&result.resolved_findings) {
            actual.remove(&gone);
        }
        actual.extend(edges_of(&result.new_findings));
        assert_eq!(actual, expected, "incremental edges differ from full check");
        expected
    }
}

pub(super) fn incomplete(result: &IncrementalCheckResult) -> Vec<&str> {
    result
        .diagnostics
        .iter()
        .filter(|d| d.kind == "incomplete_resolution")
        .map(|d| d.message.as_str())
        .collect()
}

#[test]
fn new_cross_crate_use_fails_like_the_full_check() {
    let mut repo = repo("pub fn a() {}\n");
    repo.loaded.config.dependency_rules[0].from = vec!["**/app/**".into(), "app/**".into()];
    repo.loaded.config.dependency_rules[0].to = vec!["**/infra/**".into(), "infra/**".into()];
    write(&repo.root, A, "use my_infra::db;\n\npub fn a() {}\n");
    let result = repo.check(&[A]);
    assert_eq!(result.status, IncrementalStatus::Fail);
    let full = effective_run(&repo.root, &repo.loaded, Level::Module).expect("full check");
    assert_eq!(
        edges_of(&result.new_findings),
        edges_of(&full.report.findings)
    );
    assert!(has_edge(&edges_of(&result.new_findings), "a.rs", "db.rs"));
}

#[test]
fn comment_only_edit_resolves_no_violation() {
    let source = "use my_infra::db::Pool;\nuse crate::{\n    b::X,\n    c::Y,\n};\n\npub fn a() {\n    crate::d::run();\n}\n";
    let repo = repo(source);
    assert!(has_edge(&repo.base, "a.rs", "db.rs"));
    write(&repo.root, A, &format!("// just a comment\n{source}"));
    let result = repo.check(&[A]);
    assert_eq!(edges_of(&result.resolved_findings), Edges::new());
    assert_eq!(edges_of(&result.new_findings), Edges::new());
}

#[test]
fn wrapped_grouped_use_and_inline_path_match_the_full_check() {
    let repo = repo("pub fn a() {}\n");
    write(
        &repo.root,
        A,
        "use crate::{\n    b::X,\n    c::Y,\n};\n\npub fn a() {\n    crate::d::run();\n}\n",
    );
    let edges = repo.assert_matches_full(&[A]);
    for to in ["b.rs", "c.rs", "d.rs"] {
        assert!(has_edge(&edges, "a.rs", to), "full check lacks a -> {to}");
    }
}

#[test]
fn renamed_hyphenated_and_inline_crate_paths_match_the_full_check() {
    let repo = repo("pub fn a() {}\n");
    write(
        &repo.root,
        A,
        "use store::{\n    sql::Query,\n};\n\npub fn a() {\n    my_infra::db::connect();\n}\n",
    );
    let edges = repo.assert_matches_full(&[A]);
    assert!(has_edge(&edges, "a.rs", "sql.rs"));
    assert!(has_edge(&edges, "a.rs", "db.rs"));
}

#[test]
fn ambiguous_package_and_lookalikes_add_no_edge() {
    let repo = repo("pub fn a() {}\n");
    write(
        &repo.root,
        A,
        "use twin::T;\nuse crate::b::X;\n\nmod local {\n    pub mod my_infra {\n        pub fn db() {}\n    }\n}\n\n// use store::sql::Query;\npub fn a() {\n    let _ = \"store::sql::Query\";\n    local::my_infra::db();\n}\n",
    );
    let edges = repo.assert_matches_full(&[A]);
    assert!(has_edge(&edges, "a.rs", "b.rs"));
    assert!(!edges.iter().any(|(from, to)| from.ends_with("a.rs")
        && (to.contains("twin") || to.contains("infra") || to.contains("persist"))));
}

#[test]
fn new_file_edges_match_the_full_check() {
    let repo = repo("pub fn a() {}\n");
    write(
        &repo.root,
        "crates/app/src/lib.rs",
        "pub mod a;\npub mod b;\npub mod c;\npub mod d;\npub mod e;\n",
    );
    let new = "crates/app/src/e.rs";
    write(&repo.root, new, "use my_infra::db::Pool;\n");
    let edges = repo.assert_matches_full(&["crates/app/src/lib.rs", new]);
    assert!(has_edge(&edges, "e.rs", "db.rs"));
}

#[test]
fn deleted_file_drops_its_edges() {
    let repo = repo("use my_infra::db;\n");
    fs::remove_file(repo.root.join(A)).expect("delete");
    let result = repo.check(&[A]);
    assert!(has_edge(
        &edges_of(&result.resolved_findings),
        "a.rs",
        "db.rs"
    ));
    assert_eq!(edges_of(&result.new_findings), Edges::new());
}

#[test]
fn unparsable_file_keeps_cached_edges_and_says_so() {
    let repo = repo("use my_infra::db;\nuse crate::b::X;\n");
    write(&repo.root, A, "use crate::c::Y;\npub fn a( {\n");
    let result = repo.check(&[A]);
    assert_eq!(edges_of(&result.resolved_findings), Edges::new());
    assert_eq!(edges_of(&result.new_findings), Edges::new());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.kind == "incomplete_resolution" && d.file.ends_with("a.rs")),
        "no incomplete_resolution for the unparsable file: {:?}",
        result.diagnostics
    );
}

#[test]
fn unresolved_imports_of_changed_files_only_are_reported() {
    let repo = repo("pub fn a() {}\n");
    write(
        &repo.root,
        "crates/app/src/b.rs",
        "use crate::untouched_ghost::Z;\n",
    );
    write(
        &repo.root,
        A,
        "use crate::{\n    wrapped_ghost::Thing,\n};\n",
    );
    let result = repo.check(&[A]);
    let messages = incomplete(&result);
    assert!(
        messages.iter().any(|m| m.contains("wrapped_ghost")),
        "unresolved import not named: {messages:?}"
    );
    assert!(!messages.iter().any(|m| m.contains("untouched_ghost")));
}

#[cfg(unix)]
#[test]
fn changed_paths_outside_the_root_are_not_read() {
    let repo = repo("pub fn a() {}\n");
    let outside = repo.root.parent().expect("parent").join("outside.rs");
    fs::write(&outside, "use crate::b::X;\nuse crate::topsecret_ghost;\n").expect("write");
    let link = "crates/app/src/evil.rs";
    std::os::unix::fs::symlink(&outside, repo.root.join(link)).expect("symlink");
    let result = repo.check(&[link, "../outside.rs"]);
    let full = effective_run(&repo.root, &repo.loaded, Level::Module).expect("full check");
    assert_eq!(
        edges_of(&full.report.findings),
        repo.base,
        "full check skips the link"
    );
    assert_eq!(edges_of(&result.new_findings), Edges::new());
    let shown = format!("{:?}", result.diagnostics);
    assert!(
        !shown.contains("topsecret"),
        "outside content read: {shown}"
    );
}

fn many_imports(count: usize) -> Repo {
    let repo = repo("pub fn a() {}\n");
    let body: String = (0..count)
        .map(|i| format!("use my_infra::db::Pool as Item{i};\nuse crate::b::Other{i};\n"))
        .collect();
    write(&repo.root, A, &body);
    repo
}

#[test]
fn many_imports_stay_linear() {
    let (small, large) = (many_imports(500), many_imports(2000));
    let run = |repo: &Repo| {
        let result = repo.check(&[A]);
        assert!(has_edge(&edges_of(&result.new_findings), "a.rs", "db.rs"));
    };
    let (small_cpu, large_cpu) = fastest_pair(3, || run(&small), || run(&large));
    assert!(small_cpu >= MIN_SMALL_SECS, "small_cpu={small_cpu}");
    let ratio = large_cpu / small_cpu;
    assert!(ratio < 8.0, "4x imports took {ratio:.2}x CPU");
}
