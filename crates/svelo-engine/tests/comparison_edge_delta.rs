use std::fs;
use std::path::Path;
use std::process::Command;
use svelo_engine::report::{
    EdgeDelta, append_delta_diagram, render_delta_mermaid, render_pr_comment,
};
use svelo_engine::{Level, analyze_run_quiet, compare_to_ref, load_config};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(root: &Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Edge Delta Test"]);
    git(root, &["config", "user.email", "delta@example.invalid"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

fn write_file(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

fn commit_base(root: &Path) {
    git(root, &["add", "--force", "."]);
    git(root, &["commit", "--quiet", "-m", "base"]);
    git(root, &["tag", "base"]);
}

const FLAT_TS_CONFIG: &str = "\
derive_layers = false
[project]
source_roots = []
languages = ['ts']
[modules]
depth = 0
";

const LAYERED_TS_CONFIG: &str = "\
derive_layers = false
[project]
source_roots = []
languages = ['ts']
[modules]
depth = 0
[rules]
deny_cycles = 'off'
max_scc_size = 100
[[layers]]
name = 'domain'
contains = ['domain', 'domain/**']
may_depend_on = []
[[layers]]
name = 'infra'
contains = ['infra', 'infra/**']
may_depend_on = ['domain']
";

#[test]
fn compare_to_ref_empty_edge_delta_is_omitted_from_json() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", FLAT_TS_CONFIG);
    write_file(dir.path(), "a.ts", "import './b';\n");
    write_file(dir.path(), "b.ts", "export const b = 1;\n");
    commit_base(dir.path());

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let comparison = compare_to_ref(
        dir.path(),
        &run.effective_config(),
        &run.graph,
        &run.report,
        "HEAD",
    )
    .unwrap();

    assert!(
        comparison.edge_delta.is_empty(),
        "identical tree must have empty edge_delta: {:?}",
        comparison.edge_delta
    );
    let json = serde_json::to_value(&comparison).unwrap();
    assert!(
        json.as_object().unwrap().get("edge_delta").is_none(),
        "empty edge_delta must be omitted from Comparison JSON: {json}"
    );
}

#[test]
fn compare_to_ref_detects_added_and_removed_module_edges_sorted() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", FLAT_TS_CONFIG);
    write_file(dir.path(), "a.ts", "import './b';\n");
    write_file(dir.path(), "b.ts", "export const b = 1;\n");
    write_file(dir.path(), "c.ts", "export const c = 1;\n");
    write_file(dir.path(), "d.ts", "export const d = 1;\n");
    commit_base(dir.path());

    write_file(dir.path(), "a.ts", "import './c';\n");
    write_file(dir.path(), "d.ts", "import './c';\n");

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let comparison = compare_to_ref(
        dir.path(),
        &run.effective_config(),
        &run.graph,
        &run.report,
        "base",
    )
    .unwrap();

    assert_eq!(
        comparison.edge_delta,
        EdgeDelta {
            added: vec![
                ("a.ts".into(), "c.ts".into()),
                ("d.ts".into(), "c.ts".into()),
            ],
            removed: vec![("a.ts".into(), "b.ts".into())],
            violating: Vec::new(),
        }
    );
    let json = serde_json::to_value(&comparison).unwrap();
    assert!(
        json.as_object().unwrap().get("edge_delta").is_some(),
        "non-empty edge_delta must serialize in Comparison JSON: {json}"
    );
}

#[test]
fn compare_to_ref_marks_new_cycle_edge_as_violating() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", FLAT_TS_CONFIG);
    write_file(dir.path(), "a.ts", "import './b';\n");
    write_file(dir.path(), "b.ts", "export const b = 1;\n");
    commit_base(dir.path());

    write_file(dir.path(), "b.ts", "import './a';\n");

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let comparison = compare_to_ref(
        dir.path(),
        &run.effective_config(),
        &run.graph,
        &run.report,
        "base",
    )
    .unwrap();

    assert!(
        comparison
            .edge_delta
            .violating
            .contains(&("b.ts".into(), "a.ts".into())),
        "new cycle edge b.ts -> a.ts must be marked violating: {:?}",
        comparison.edge_delta
    );
    assert!(
        !comparison
            .edge_delta
            .added
            .contains(&("b.ts".into(), "a.ts".into())),
        "violating edge must not be duplicated in added: {:?}",
        comparison.edge_delta
    );
    assert!(comparison.edge_delta.removed.is_empty());
}

#[test]
fn compare_to_ref_marks_new_layer_violation_edge_at_module_depth_as_violating() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", LAYERED_TS_CONFIG);
    write_file(dir.path(), "domain/model.ts", "export const m = 1;\n");
    write_file(dir.path(), "infra/repo.ts", "import '../domain/model';\n");
    commit_base(dir.path());

    write_file(dir.path(), "domain/model.ts", "import '../infra/repo';\n");

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let comparison = compare_to_ref(
        dir.path(),
        &run.effective_config(),
        &run.graph,
        &run.report,
        "base",
    )
    .unwrap();

    assert!(
        comparison
            .edge_delta
            .violating
            .contains(&("domain".into(), "infra".into())),
        "new layer violation domain -> infra must be marked violating: {:?}",
        comparison.edge_delta
    );
    assert!(
        !comparison
            .edge_delta
            .added
            .contains(&("domain".into(), "infra".into())),
        "violating layer edge must not be duplicated in added: {:?}",
        comparison.edge_delta
    );
}

#[test]
fn compare_to_ref_marks_acyclic_layer_violation_edge_as_violating() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", LAYERED_TS_CONFIG);
    write_file(dir.path(), "domain/model.ts", "export const m = 1;\n");
    write_file(dir.path(), "infra/repo.ts", "export const r = 1;\n");
    commit_base(dir.path());

    // Purely acyclic layer violation: infra does NOT depend on domain, so no cycle exists.
    write_file(dir.path(), "domain/model.ts", "import '../infra/repo';\n");

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let comparison = compare_to_ref(
        dir.path(),
        &run.effective_config(),
        &run.graph,
        &run.report,
        "base",
    )
    .unwrap();

    assert!(
        comparison
            .edge_delta
            .violating
            .contains(&("domain".into(), "infra".into())),
        "acyclic layer violation domain -> infra must be marked violating: {:?}",
        comparison.edge_delta
    );
    assert!(
        !comparison
            .edge_delta
            .added
            .contains(&("domain".into(), "infra".into())),
        "acyclic violating layer edge must not be in added: {:?}",
        comparison.edge_delta
    );
}

#[test]
fn compare_to_ref_edge_delta_feeds_pr_comment_diagram_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    write_file(dir.path(), "svelo.toml", FLAT_TS_CONFIG);
    write_file(dir.path(), "a.ts", "import './b';\n");
    write_file(dir.path(), "b.ts", "export const b = 1;\n");
    commit_base(dir.path());

    let loaded = load_config(None, dir.path()).expect("fixture config parses cleanly");
    let clean_run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let clean_cmp = compare_to_ref(
        dir.path(),
        &clean_run.effective_config(),
        &clean_run.graph,
        &clean_run.report,
        "HEAD",
    )
    .unwrap();
    let base_review = clean_cmp.base_review.as_ref().expect("base_review present");
    let base_md = render_pr_comment(base_review, base_review, &Default::default());
    let mut clean_md = base_md.clone();
    assert_eq!(render_delta_mermaid(&clean_cmp.edge_delta, 30), None);
    append_delta_diagram(&mut clean_md, &clean_cmp.edge_delta);
    assert_eq!(
        clean_md, base_md,
        "no edge delta -> byte-identical PR comment"
    );

    write_file(dir.path(), "b.ts", "import './a';\n");
    let dirty_run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let dirty_cmp = compare_to_ref(
        dir.path(),
        &dirty_run.effective_config(),
        &dirty_run.graph,
        &dirty_run.report,
        "base",
    )
    .unwrap();
    let mut dirty_md = base_md;
    append_delta_diagram(&mut dirty_md, &dirty_cmp.edge_delta);
    assert!(dirty_md.contains("```mermaid\n"), "{dirty_md}");
    assert!(dirty_md.contains("flowchart LR"), "{dirty_md}");
    assert!(dirty_md.contains("stroke:#dc2626"), "{dirty_md}");
}
