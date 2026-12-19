use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use crate::blame::{
    BlameConfidence, BlameMode, BlameMonotonicity, BlameOptions, BlameStatus, BlameTarget,
    CycleMatchMode, IntroductionKind, TransitionKind, blame_cycle, blame_finding,
    blame_with_limits,
};
use crate::config::load_config;
use crate::history::{HistoryOptions, sample_architecture_history};
use crate::history_git::HistoryStep;

fn run_git(root: &Path, args: &[&str], date: Option<&str>) {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args);
    if let Some(ts) = date {
        cmd.env("GIT_AUTHOR_DATE", ts).env("GIT_COMMITTER_DATE", ts);
    }
    let output = cmd.output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_ts_repo(extra_toml: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q", "-b", "main"], None);
    run_git(
        dir.path(),
        &["config", "user.email", "alice@example.invalid"],
        None,
    );
    run_git(dir.path(), &["config", "user.name", "Alice Dev"], None);
    run_git(dir.path(), &["config", "commit.gpgsign", "false"], None);
    let toml = format!(
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n{extra_toml}"
    );
    fs::write(dir.path().join("svelo.toml"), toml).expect("config");
    dir
}

fn commit_files(root: &Path, files: &[(&str, &str)], msg: &str, date: &str) {
    for (rel, content) in files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, content).expect("write");
    }
    run_git(root, &["add", "-A"], None);
    run_git(root, &["commit", "-qm", msg], Some(date));
}

#[test]
fn binary_bisect_finds_linear_cycle_via_finding_id_and_attributes_edge() {
    let dir = init_ts_repo("");
    commit_files(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "c1 clean",
        "2026-01-01T10:00:00Z",
    );
    for i in 2..=5 {
        commit_files(
            dir.path(),
            &[(
                "src/a/index.ts",
                &format!("import '../b/index';\nexport const a = {i};\n"),
            )],
            &format!("c{i} harmless"),
            &format!("2026-01-0{i}T10:00:00Z"),
        );
    }
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "c6 close cycle b->a",
        "2026-01-06T10:00:00Z",
    );
    for i in 7..=10 {
        commit_files(
            dir.path(),
            &[(
                "src/a/index.ts",
                &format!("import '../b/index';\nexport const a = {i};\n"),
            )],
            &format!("c{i} later"),
            &format!("2026-01-{i:02}T10:00:00Z"),
        );
    }

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = BlameOptions {
        since: Some("2026-01-01".into()),
        ..Default::default()
    };
    let report = blame_cycle(dir.path(), &loaded, "scc-1", CycleMatchMode::Exact, &opts)
        .expect("blame cycle");
    assert_eq!(report.status, BlameStatus::Found);
    assert_eq!(report.confidence, BlameConfidence::ExactTransition);
    assert_eq!(report.monotonicity, BlameMonotonicity::AssumedMonotonic);
    assert_eq!(
        report.introduction_kind,
        Some(IntroductionKind::DirectCommit)
    );
    let culprit = report.culprit.as_ref().expect("culprit");
    assert_eq!(culprit.subject, "c6 close cycle b->a");
    assert_eq!(culprit.author, "Alice Dev");
    assert_eq!(culprit.email, "alice@example.invalid");
    assert!(!culprit.is_merge);
    assert_eq!(culprit.changed_files, vec!["src/b/index.ts"]);
    assert!(
        report.probes_used <= 6,
        "binary bisect over 10 commits should use O(log N) probes, used {}",
        report.probes_used
    );
    assert!(
        report
            .introducing_edges
            .iter()
            .any(|e| e.from == "b" && e.to == "a" && e.file == "b/index.ts" && e.line == 1),
        "expected b->a introducing edge, got {:?}",
        report.introducing_edges
    );
    assert!(
        report
            .limitations
            .iter()
            .any(|l| l.contains("monotonicity"))
    );

    // CycleEdge target also pinpoints the same commit.
    let edge_report = blame_finding(
        dir.path(),
        &loaded,
        &BlameTarget::CycleEdge {
            from: "b".into(),
            to: "a".into(),
        },
        &opts,
    )
    .expect("blame edge");
    assert_eq!(edge_report.status, BlameStatus::Found);
    assert_eq!(edge_report.culprit.unwrap().subject, "c6 close cycle b->a");
}

#[test]
fn dirty_worktree_reports_uncommitted_and_pre_existing_reports_shallow() {
    let dir = init_ts_repo("");
    commit_files(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "clean head",
        "2026-01-01T10:00:00Z",
    );
    // Introduce cycle only in dirty working tree (uncommitted).
    fs::write(
        dir.path().join("src/b/index.ts"),
        "import '../a/index';\nexport const b = 1;\n",
    )
    .expect("dirty");

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = BlameOptions {
        since: Some("2026-01-01".into()),
        ..Default::default()
    };
    let dirty_report = blame_finding(
        dir.path(),
        &loaded,
        &BlameTarget::CycleEdge {
            from: "b".into(),
            to: "a".into(),
        },
        &opts,
    )
    .expect("dirty blame");
    assert_eq!(dirty_report.status, BlameStatus::UncommittedOrAbsentAtHead);
    assert!(dirty_report.culprit.is_none());

    // Commit the cycle so it is pre-existing at the start of a shallow clone.
    run_git(dir.path(), &["add", "src/b/index.ts"], None);
    run_git(
        dir.path(),
        &["commit", "-qm", "already cyclic"],
        Some("2026-01-02T10:00:00Z"),
    );
    let shallow_parent = tempfile::tempdir().expect("tempdir");
    let shallow_dir = shallow_parent.path().join("shallow");
    let url = format!("file://{}", dir.path().display());
    let clone = Command::new("git")
        .args(["clone", "--quiet", "--depth", "1", &url])
        .arg(&shallow_dir)
        .output()
        .expect("clone");
    assert!(clone.status.success());

    let shallow_loaded = load_config(None, &shallow_dir).expect("load");
    let pre = blame_cycle(
        &shallow_dir,
        &shallow_loaded,
        "scc-1",
        CycleMatchMode::Exact,
        &opts,
    )
    .expect("pre-existing");
    assert_eq!(pre.status, BlameStatus::PreExisting);
    assert!(pre.evidence.shallow);
    assert!(pre.gaps.iter().any(|g| g.contains("shallow")));
}

#[test]
fn oscillating_cycle_detected_in_linear_mode_and_via_history_cache() {
    let dir = init_ts_repo("");
    commit_files(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "c1 clean",
        "2026-01-01T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "c2 introduce",
        "2026-01-05T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[("src/b/index.ts", "export const b = 3;\n")],
        "c3 resolve",
        "2026-01-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 4;\n",
        )],
        "c4 reintroduce",
        "2026-01-15T10:00:00Z",
    );

    let loaded = load_config(None, dir.path()).expect("load");
    let linear_opts = BlameOptions {
        since: Some("2026-01-01".into()),
        mode: BlameMode::Linear,
        ..Default::default()
    };
    let linear = blame_cycle(
        dir.path(),
        &loaded,
        "scc-1",
        CycleMatchMode::Exact,
        &linear_opts,
    )
    .expect("linear");
    assert_eq!(linear.status, BlameStatus::Found);
    assert_eq!(
        linear.monotonicity,
        BlameMonotonicity::NonMonotonicOscillating
    );
    let kinds: Vec<TransitionKind> = linear.transitions.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds,
        vec![
            TransitionKind::Introduced,
            TransitionKind::Resolved,
            TransitionKind::Reintroduced
        ]
    );
    assert_eq!(linear.culprit.unwrap().subject, "c4 reintroduce");

    // Populate .svelo/history/ cache and verify binary mode flags oscillation + uses cache hits.
    let hist_opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        ..Default::default()
    };
    sample_architecture_history(dir.path(), &loaded, &hist_opts).expect("build cache");

    let binary_opts = BlameOptions {
        since: Some("2026-01-01".into()),
        mode: BlameMode::Binary,
        ..Default::default()
    };
    let binary = blame_cycle(
        dir.path(),
        &loaded,
        "scc-1",
        CycleMatchMode::Exact,
        &binary_opts,
    )
    .expect("binary with cache");
    assert_eq!(
        binary.monotonicity,
        BlameMonotonicity::NonMonotonicOscillating
    );
    assert!(
        binary.cache_hits > 0,
        "expected free probes from history cache"
    );
}

#[test]
fn detects_merge_interaction_and_drills_into_merged_branch_commits() {
    // 1. Merge interaction: neither parent has a cycle, merge closes a <-> b.
    let dir = init_ts_repo("");
    commit_files(
        dir.path(),
        &[
            ("src/a/index.ts", "export const a = 1;\n"),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "base",
        "2026-01-01T10:00:00Z",
    );
    run_git(dir.path(), &["checkout", "-qb", "feature"], None);
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "feature b->a",
        "2026-01-02T10:00:00Z",
    );
    run_git(dir.path(), &["checkout", "-q", "main"], None);
    commit_files(
        dir.path(),
        &[(
            "src/a/index.ts",
            "import '../b/index';\nexport const a = 2;\n",
        )],
        "main a->b",
        "2026-01-03T10:00:00Z",
    );
    run_git(
        dir.path(),
        &["merge", "--no-ff", "-qm", "merge feature", "feature"],
        Some("2026-01-04T10:00:00Z"),
    );

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = BlameOptions {
        since: Some("2026-01-01".into()),
        ..Default::default()
    };
    let report = blame_cycle(dir.path(), &loaded, "scc-1", CycleMatchMode::Exact, &opts)
        .expect("merge interaction");
    assert_eq!(report.status, BlameStatus::Found);
    assert_eq!(
        report.introduction_kind,
        Some(IntroductionKind::MergeInteraction)
    );
    assert!(report.culprit.as_ref().unwrap().is_merge);
    assert!(report.merge_commit.is_some());

    // 2. Side branch introduces cycle directly before merge -> drills into side branch.
    let dir2 = init_ts_repo("");
    commit_files(
        dir2.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "base",
        "2026-01-01T10:00:00Z",
    );
    run_git(dir2.path(), &["checkout", "-qb", "feat-cycle"], None);
    commit_files(
        dir2.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "feat introduces cycle",
        "2026-01-02T10:00:00Z",
    );
    run_git(dir2.path(), &["checkout", "-q", "main"], None);
    commit_files(
        dir2.path(),
        &[("src/c/index.ts", "export const c = 1;\n")],
        "main unrelated",
        "2026-01-03T10:00:00Z",
    );
    run_git(
        dir2.path(),
        &["merge", "--no-ff", "-qm", "merge feat-cycle", "feat-cycle"],
        Some("2026-01-04T10:00:00Z"),
    );

    let loaded2 = load_config(None, dir2.path()).expect("load2");
    let report2 = blame_cycle(dir2.path(), &loaded2, "scc-1", CycleMatchMode::Exact, &opts)
        .expect("drill into branch");
    assert_eq!(
        report2.introduction_kind,
        Some(IntroductionKind::MergedBranchCommit)
    );
    assert_eq!(report2.culprit.unwrap().subject, "feat introduces cycle");
    assert_eq!(report2.merge_commit.unwrap().subject, "merge feat-cycle");
}

#[test]
fn detects_predecessor_cycle_overlap_layer_violation_shared_table_rename_and_bounded_range() {
    // 1. Growing SCC + predecessor_cycle + overlap + module creation/rename gap
    let dir = init_ts_repo("");
    commit_files(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "c1 clean",
        "2026-01-01T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "c2 cycle a-b",
        "2026-01-02T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[
            (
                "src/b/index.ts",
                "import '../c/index';\nexport const b = 3;\n",
            ),
            (
                "src/c/index.ts",
                "import '../a/index';\nexport const c = 1;\n",
            ),
        ],
        "c3 expand to c",
        "2026-01-03T10:00:00Z",
    );
    let loaded = load_config(None, dir.path()).expect("load");
    let opts = BlameOptions {
        since: Some("2026-01-01".into()),
        ..Default::default()
    };
    let exact =
        blame_cycle(dir.path(), &loaded, "scc-1", CycleMatchMode::Exact, &opts).expect("exact");
    assert_eq!(exact.culprit.as_ref().unwrap().subject, "c3 expand to c");
    assert_eq!(exact.introduction_kind, Some(IntroductionKind::SccExpanded));
    let pred = exact.predecessor_cycle.expect("predecessor cycle");
    assert_eq!(pred.nodes, vec!["a", "b"]);
    assert_eq!(pred.added_nodes, vec!["c"]);
    assert!(
        exact
            .gaps
            .iter()
            .any(|g| g.contains("module_created_or_renamed_at_commit") && g.contains("`c`")),
        "expected module_created_or_renamed_at_commit gap, got {:?}",
        exact.gaps
    );

    let overlap =
        blame_cycle(dir.path(), &loaded, "scc-1", CycleMatchMode::Overlap, &opts).expect("overlap");
    assert_eq!(overlap.culprit.unwrap().subject, "c2 cycle a-b");

    // 2. Layer violation
    let layer_dir = init_ts_repo(
        "[[layers]]\nname = \"domain\"\ncontains = [\"domain/**\", \"domain\"]\nmay_depend_on = []\n[[layers]]\nname = \"infra\"\ncontains = [\"infra/**\", \"infra\"]\nmay_depend_on = [\"domain\"]\n",
    );
    commit_files(
        layer_dir.path(),
        &[
            ("src/domain/model.ts", "export const m = 1;\n"),
            (
                "src/infra/db.ts",
                "import '../domain/model';\nexport const d = 1;\n",
            ),
        ],
        "clean layers",
        "2026-01-01T10:00:00Z",
    );
    commit_files(
        layer_dir.path(),
        &[(
            "src/domain/model.ts",
            "import '../infra/db';\nexport const m = 2;\n",
        )],
        "break layer rule",
        "2026-01-02T10:00:00Z",
    );
    let layer_loaded = load_config(None, layer_dir.path()).expect("load layers");
    let layer_blame = blame_finding(
        layer_dir.path(),
        &layer_loaded,
        &BlameTarget::LayerViolation {
            from: "domain".into(),
            to: "infra".into(),
        },
        &opts,
    )
    .expect("blame layer");
    assert_eq!(layer_blame.status, BlameStatus::Found);
    assert_eq!(layer_blame.culprit.unwrap().subject, "break layer rule");

    // 3. Shared table
    let svc_dir = init_ts_repo("");
    commit_files(
        svc_dir.path(),
        &[
            (
                "docker-compose.yml",
                "services:\n  db:\n    image: postgres:16\n  svc-a:\n    build: ./svc-a\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n  svc-b:\n    build: ./svc-b\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n",
            ),
            ("src/a/index.ts", "export const a = 1;\n"),
            (
                "svc-a/schema.sql",
                "CREATE TABLE orders (id INT PRIMARY KEY);\n",
            ),
            (
                "svc-b/schema.sql",
                "CREATE TABLE invoices (id INT PRIMARY KEY);\n",
            ),
        ],
        "separate tables",
        "2026-01-01T10:00:00Z",
    );
    commit_files(
        svc_dir.path(),
        &[(
            "svc-b/app.ts",
            "export const sql = \"SELECT id FROM orders\";\n",
        )],
        "svc-b reads orders",
        "2026-01-02T10:00:00Z",
    );
    let svc_loaded = load_config(None, svc_dir.path()).expect("load svc");
    let tbl_blame = blame_finding(
        svc_dir.path(),
        &svc_loaded,
        &BlameTarget::SharedTable {
            schema: None,
            table: "orders".into(),
        },
        &opts,
    )
    .expect("blame shared table");
    assert_eq!(tbl_blame.status, BlameStatus::Found);
    assert_eq!(tbl_blame.culprit.unwrap().subject, "svc-b reads orders");

    // 4. Unreadable (oversized) commit in the middle yields bounded_range + uncertain_commits.
    let unc_dir = init_ts_repo("");
    commit_files(
        unc_dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "c1 clean",
        "2026-01-01T10:00:00Z",
    );
    commit_files(
        unc_dir.path(),
        &[("src/b/huge.txt", &"x".repeat(4096))],
        "c2 unreadable huge",
        "2026-01-02T10:00:00Z",
    );
    fs::remove_file(unc_dir.path().join("src/b/huge.txt")).expect("rm");
    commit_files(
        unc_dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "c3 cyclic small",
        "2026-01-03T10:00:00Z",
    );
    let unc_loaded = load_config(None, unc_dir.path()).expect("load unc");
    let cancel = AtomicBool::new(false);
    let bounded = blame_with_limits(
        unc_dir.path(),
        &unc_loaded,
        &BlameTarget::CycleEdge {
            from: "b".into(),
            to: "a".into(),
        },
        &opts,
        (100, 1024),
        &cancel,
    )
    .expect("bounded");
    assert_eq!(bounded.status, BlameStatus::Found);
    assert_eq!(bounded.confidence, BlameConfidence::BoundedRange);
    assert_eq!(bounded.uncertain_commits.len(), 1);
}
