//! `check --changed`: deep input, and module trees the directory rule misses.

use std::path::Path;
use std::time::Instant;

use crate::cache::load_for_incremental;
use crate::effective::analyze_run_quiet;
use crate::incremental_patch::patch_cached_graph;
use crate::incremental_rust_tests::{Edges, Repo, edges_of, has_edge, incomplete, repo, write};
use crate::pipeline::Level;

const A: &str = "crates/app/src/a.rs";
const B: &str = "crates/app/src/b.rs";

impl Repo {
    /// Write `files`, then cache them as the base state.
    fn rewarm(&mut self, files: &[(&str, &str)]) {
        for (rel, content) in files {
            write(&self.root, rel, content);
        }
        let warm = analyze_run_quiet(&self.root, &self.loaded, Level::Module).expect("warm");
        self.base = edges_of(&warm.report.findings);
    }
}

/// A comment-only edit of `changed` must keep the edge `from` -> `to`.
fn comment_edit_keeps(files: &[(&str, &str)], changed: &str, from: &str, to: &str) {
    let mut repo = repo("pub fn a() {}\n");
    // `tests/` is excluded by default; one case needs it walked.
    repo.loaded.config.project.exclude.clear();
    repo.rewarm(files);
    assert!(has_edge(&repo.base, from, to), "base: {:?}", repo.base);
    let source = std::fs::read_to_string(repo.root.join(changed)).expect("read");
    write(&repo.root, changed, &format!("// comment\n{source}"));
    repo.assert_matches_full(&[changed]);
}

#[test]
fn crate_root_above_the_changed_directory() {
    comment_edit_keeps(
        &[
            ("tool/main.rs", "mod d;\npub struct K;\nfn main() {}\n"),
            ("tool/d/mod.rs", "pub mod e;\n"),
            ("tool/d/e.rs", "use crate::K;\n"),
        ],
        "tool/d/e.rs",
        "e.rs",
        "main.rs",
    );
}

#[test]
fn nested_src_directory_inside_a_crate() {
    comment_edit_keeps(
        &[
            (
                "crates/app/src/lib.rs",
                "pub mod a;\npub mod b;\npub mod g;\n",
            ),
            ("crates/app/src/g/mod.rs", "pub mod src;\n"),
            ("crates/app/src/g/src/mod.rs", "pub mod z;\n"),
            ("crates/app/src/g/src/z.rs", "use crate::b::X;\n"),
        ],
        "crates/app/src/g/src/z.rs",
        "z.rs",
        "b.rs",
    );
}

const MAIN: &str = "#[path = \"../shared/x.rs\"]\nmod o;\npub struct K;\nfn main() {}\n";

#[test]
fn path_attribute_outside_src() {
    comment_edit_keeps(
        &[("shared/x.rs", "pub fn x() {}\n"), ("tool/main.rs", MAIN)],
        "tool/main.rs",
        "main.rs",
        "x.rs",
    );
}

#[test]
fn path_attribute_from_tests_into_src() {
    comment_edit_keeps(
        &[(
            "crates/app/tests/t.rs",
            "#[path = \"../src/b.rs\"]\nmod b;\n",
        )],
        "crates/app/tests/t.rs",
        "t.rs",
        "b.rs",
    );
}

#[test]
fn changed_file_included_by_a_path_attribute() {
    comment_edit_keeps(
        &[("shared/x.rs", "use crate::K;\n"), ("tool/main.rs", MAIN)],
        "shared/x.rs",
        "x.rs",
        "main.rs",
    );
}

#[test]
fn newly_added_path_attribute() {
    let mut repo = repo("pub fn a() {}\n");
    repo.rewarm(&[
        ("shared/x.rs", "pub fn x() {}\n"),
        ("tool/main.rs", "fn main() {}\n"),
    ]);
    write(&repo.root, "tool/main.rs", MAIN);
    let edges = repo.assert_matches_full(&["tool/main.rs"]);
    assert!(has_edge(&edges, "main.rs", "x.rs"));
}

fn parens(depth: usize) -> String {
    format!(
        "pub fn deep() {{ let _ = {}1{}; }}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    )
}

/// `broken` is written after the cache is warm; `changed` gets a comment.
fn deep_input_keeps_edges(broken: &str, content: &str) {
    let repo = repo("use crate::b::X;\n");
    write(&repo.root, broken, content);
    if broken != A {
        write(&repo.root, A, "// comment\nuse crate::b::X;\n");
    }
    let result = repo.check(&[A]);
    assert_eq!(edges_of(&result.resolved_findings), Edges::new());
    assert_eq!(edges_of(&result.new_findings), Edges::new());
    let name = Path::new(broken).file_name().expect("name");
    let name = name.to_str().expect("utf-8");
    assert!(
        result.diagnostics.iter().any(|d| d.file.ends_with(name)),
        "{:?}",
        incomplete(&result)
    );
    assert!(incomplete(&result).iter().any(|m| m.contains("nesting")));
}

#[test]
fn deep_parentheses_in_the_changed_file() {
    deep_input_keeps_edges(A, &format!("use crate::b::X;\n{}", parens(3000)));
}

#[test]
fn deep_modules_in_the_changed_file() {
    let nested = format!("{}{}", "mod m {".repeat(3000), "}".repeat(3000));
    deep_input_keeps_edges(A, &format!("use crate::b::X;\n{nested}\n"));
}

#[test]
fn deep_parentheses_in_an_unchanged_file() {
    deep_input_keeps_edges(B, &parens(5000));
}

#[test]
fn an_expired_deadline_gives_no_patched_graph() {
    let repo = repo("use crate::b::X;\n");
    let entry = load_for_incremental(&repo.root).expect("warm cache");
    let changed = [A.to_string()];
    let patch = |deadline| {
        patch_cached_graph(&repo.root, &entry, &[], &changed, deadline)
            .expect("patch")
            .is_some()
    };
    assert!(!patch(Some(Instant::now())));
    assert!(patch(None));
}

#[test]
fn glob_limit_warning_reports_incomplete_resolution_and_keeps_edges() {
    use std::collections::HashMap;
    use svelo_core::NodeId;
    use svelo_semantic::scanned_file::ScannedFile;

    use crate::incremental_rust::{ChangedRust, RustPatch, report};

    let files = [ScannedFile {
        rel_path: A.into(),
        stripped: "app/src/a.rs".into(),
        prefix: String::new(),
        node_name: "app/src/a.rs".into(),
        lang: "rs",
        extraction: Default::default(),
    }];
    let changed = [ChangedRust {
        node_id: NodeId(1),
        rel_path: A,
        stripped: "app/src/a.rs",
        text: "use crate::b::X;\n",
    }];
    let node_of = HashMap::from([("app/src/a.rs".to_string(), NodeId(1))]);
    let warnings = [
        "Rust import analysis stopped expanding glob imports in app/src/a.rs: exceeded 6000000 aliases"
            .to_string(),
    ];
    let mut patch = RustPatch::default();
    report(&files, &changed, &warnings, &node_of, &mut patch);
    assert!(
        patch.unparsed.is_empty(),
        "glob limit must keep explicit edges instead of marking the file unparsed"
    );
    assert_eq!(patch.diagnostics.len(), 1, "{:?}", patch.diagnostics);
    assert_eq!(patch.diagnostics[0].file, A);
    assert_eq!(patch.diagnostics[0].line, None);
    assert!(
        patch.diagnostics[0]
            .message
            .contains("stopped expanding glob imports")
    );
}

#[test]
fn dependency_crates_scan_is_not_quadratic() {
    use crate::cache::CacheEntry;
    use crate::incremental_rust::{ChangedRust, patch_rust};
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    let build = |n: usize| {
        let mut r = repo("pub fn a() {}\n");
        let (mut deps, mut body) = (String::new(), String::from("pub fn a() {}\n"));
        for i in 0..n {
            let _ = writeln!(deps, "dep_{i} = {{ path = \"../dep_{i}\" }}");
            let _ = writeln!(
                body,
                "// pad_{i}_abcdefghijklmnopqrstuvwxyz_abcdefghijklmnopqrstuvwxyz_abcdefghijklmnopqrstuvwxyz"
            );
        }
        let toml = format!(
            "[package]\nname = \"my-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{deps}"
        );
        write(&r.root, "crates/app/Cargo.toml", &toml);
        write(&r.root, A, &body);
        r.rewarm(&[]);
        let entry = load_for_incremental(&r.root).expect("warm cache");
        let nodes: HashMap<_, _> = entry
            .graph
            .nodes
            .iter()
            .map(|n| (n.name.clone(), n.id))
            .collect();
        (r, entry, body, nodes)
    };
    let (sr, se, sb, sn) = build(500);
    let (lr, le, lb, ln) = build(2_000);
    let run = |r: &Repo, e: &CacheEntry, text: &str, nodes: &HashMap<_, _>| {
        let stripped = e.source_names[A].as_str();
        let ch = [ChangedRust {
            node_id: nodes[stripped],
            rel_path: A,
            stripped,
            text,
        }];
        assert!(
            patch_rust(&r.root, e, &ch, &[], nodes, None)
                .unwrap()
                .is_some()
        );
    };
    let (small, large) = fastest_pair(3, || run(&sr, &se, &sb, &sn), || run(&lr, &le, &lb, &ln));
    assert!(small >= MIN_SMALL_SECS, "small {small:.4}s");
    let ratio = large / small;
    assert!(ratio < 8.0, "ratio {ratio:.1} ({small:.4}s vs {large:.4}s)");
}

#[cfg(unix)]
#[test]
fn expired_deadline_stops_patch_rust_before_reading_files() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::incremental_rust::{ChangedRust, patch_rust};

    let r = repo("use crate::b::X;\n");
    let entry = load_for_incremental(&r.root).expect("warm cache");
    let node_of: HashMap<String, _> = entry
        .graph
        .nodes
        .iter()
        .map(|node| (node.name.clone(), node.id))
        .collect();
    let stripped = entry.source_names[A].as_str();
    let changed = [ChangedRust {
        node_id: node_of[stripped],
        rel_path: A,
        stripped,
        text: "use crate::b::X;\n",
    }];
    let b_path = r.root.join(B);
    std::fs::set_permissions(&b_path, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let outcome = patch_rust(
        &r.root,
        &entry,
        &changed,
        &[],
        &node_of,
        Some(Instant::now()),
    );
    let _ = std::fs::set_permissions(&b_path, std::fs::Permissions::from_mode(0o644));
    assert!(
        outcome
            .expect("expired deadline must return before reading files")
            .is_none()
    );
}
