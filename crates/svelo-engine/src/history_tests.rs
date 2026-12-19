use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::load_config;
use crate::history::{
    HistoryOptions, HistoryPointStatus, sample_architecture_history,
    sample_architecture_history_cancellable, sample_with_limits,
};
use crate::history_cache::{SEMANTIC_STATUS_UNMEASURED, read_history_frames};
use crate::history_git::HistoryStep;
use crate::snapshot::read_snapshots;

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

fn init_ts_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"], None);
    run_git(
        dir.path(),
        &["config", "user.email", "dev@example.invalid"],
        None,
    );
    run_git(dir.path(), &["config", "user.name", "Dev"], None);
    run_git(dir.path(), &["config", "commit.gpgsign", "false"], None);
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 1\n",
    )
    .expect("config");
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
    run_git(root, &["add", "."], None);
    run_git(root, &["commit", "-qm", msg], Some(date));
}

#[test]
fn multi_commit_fixture_tracks_rising_cycles_and_static_health_without_semantic_helpers() {
    let dir = init_ts_repo();
    commit_files(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
            ("src/c/index.ts", "export const c = 1;\n"),
        ],
        "c1 acyclic",
        "2026-01-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 1;\n",
        )],
        "c2 cycle a-b",
        "2026-02-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[
            (
                "src/b/index.ts",
                "import '../c/index';\nexport const b = 1;\n",
            ),
            (
                "src/c/index.ts",
                "import '../a/index';\nexport const c = 1;\n",
            ),
        ],
        "c3 cycle a-b-c",
        "2026-03-10T10:00:00Z",
    );

    let loaded = load_config(None, dir.path()).expect("load config");
    let opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        ..Default::default()
    };
    let report = sample_architecture_history(dir.path(), &loaded, &opts).expect("sample");
    assert_eq!(report.points.len(), 3);
    assert_eq!(report.computed_points, 3);
    assert_eq!(report.cached_points, 0);
    assert_eq!(report.skipped_points, 0);
    assert!(!report.cancelled);
    assert_eq!(report.semantic_status, SEMANTIC_STATUS_UNMEASURED);

    assert_eq!(report.points[0].sccs, 0);
    assert_eq!(report.points[0].cyclic_nodes, 0);
    assert_eq!(report.points[1].sccs, 1);
    assert_eq!(report.points[1].largest_scc, 2);
    assert_eq!(report.points[1].cyclic_nodes, 2);
    assert_eq!(report.points[2].sccs, 1);
    assert_eq!(report.points[2].largest_scc, 3);
    assert_eq!(report.points[2].cyclic_nodes, 3);
    assert!(
        report.points[0]
            .health
            .as_ref()
            .and_then(|h| h.score)
            .is_some()
    );
    assert!(
        report.points[0].health.as_ref().unwrap().score.unwrap()
            > report.points[2].health.as_ref().unwrap().score.unwrap(),
        "health should drop when cycles grow"
    );

    // Persisted snapshots and replay frames are present and readable.
    let snaps = read_snapshots(dir.path());
    assert_eq!(snaps.len(), 3);
    assert!(
        snaps
            .iter()
            .all(|s| s.review_kpis.as_ref().unwrap().zones.is_none())
    );
    assert_eq!(
        read_history_frames(dir.path(), &report.config_hash).len(),
        3
    );

    // Read-only MCP mode (persist_cache = false, use_cache = false) computes without writing.
    let ro_dir = init_ts_repo();
    commit_files(
        ro_dir.path(),
        &[("src/a/index.ts", "export const a = 1;\n")],
        "only",
        "2026-01-10T10:00:00Z",
    );
    let ro_loaded = load_config(None, ro_dir.path()).expect("load");
    let ro_opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        persist_cache: false,
        ..Default::default()
    };
    let ro = sample_architecture_history(ro_dir.path(), &ro_loaded, &ro_opts).expect("ro");
    assert_eq!(ro.points.len(), 1);
    assert!(!ro_dir.path().join(".svelo/history").exists());
}

#[test]
fn include_services_detects_shared_table_in_historical_commit() {
    let dir = init_ts_repo();
    commit_files(
        dir.path(),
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
        "disjoint tables",
        "2026-01-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[(
            "svc-b/app.ts",
            "export const q = \"SELECT id FROM orders\";\n",
        )],
        "share orders table",
        "2026-02-10T10:00:00Z",
    );

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        include_services: true,
        ..Default::default()
    };
    let report = sample_architecture_history(dir.path(), &loaded, &opts).expect("history");
    assert_eq!(report.points.len(), 2);
    let first = report.points[0].services_summary.as_ref().expect("s0");
    let second = report.points[1].services_summary.as_ref().expect("s1");
    assert_eq!(first.shared_tables, 0);
    assert_eq!(second.shared_tables, 1);
    assert_eq!(second.shared_table_names, vec!["orders"]);
}

#[test]
fn cancellation_after_two_of_five_commits_resumes_with_cache_hits() {
    let dir = init_ts_repo();
    for i in 1..=5 {
        commit_files(
            dir.path(),
            &[("src/a/index.ts", &format!("export const v = {i};\n"))],
            &format!("commit {i}"),
            &format!("2026-0{i}-10T10:00:00Z"),
        );
    }

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let mut seen = 0usize;
    let first = sample_architecture_history_cancellable(
        dir.path(),
        &loaded,
        &opts,
        &cancel,
        &mut |progress| {
            seen = progress.current;
            if progress.current == 2 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .expect("partial");
    assert!(first.cancelled);
    assert_eq!(seen, 2);
    assert_eq!(first.points.len(), 2);
    assert_eq!(first.computed_points, 2);
    assert_eq!(first.cached_points, 0);

    // Second run resumes cleanly from the 2 cached points and computes only the remaining 3.
    let second = sample_architecture_history(dir.path(), &loaded, &opts).expect("resumed");
    assert!(!second.cancelled);
    assert_eq!(second.points.len(), 5);
    assert_eq!(second.cached_points, 2);
    assert_eq!(second.computed_points, 3);
    assert!(second.points[0].cache_hit && second.points[1].cache_hit);
    assert!(!second.points[2].cache_hit);
}

#[test]
fn oversized_commit_is_recorded_as_skipped_without_aborting_run() {
    let dir = init_ts_repo();
    commit_files(
        dir.path(),
        &[("src/a/index.ts", "export const a = 1;\n")],
        "small-1",
        "2026-01-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[("src/a/big.txt", &"x".repeat(4096))],
        "oversized",
        "2026-02-10T10:00:00Z",
    );
    commit_files(
        dir.path(),
        &[("src/a/index.ts", "export const a = 2;\n")],
        "still oversized",
        "2026-03-10T10:00:00Z",
    );
    fs::remove_file(dir.path().join("src/a/big.txt")).expect("rm big");
    run_git(dir.path(), &["add", "-A"], None);
    run_git(
        dir.path(),
        &["commit", "-qm", "small-again"],
        Some("2026-04-10T10:00:00Z"),
    );

    let loaded = load_config(None, dir.path()).expect("load");
    let opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        persist_cache: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let report = sample_with_limits(
        dir.path(),
        &loaded,
        &opts,
        (100, 1024),
        &cancel,
        &mut |_| {},
    )
    .expect("tolerant run");
    assert_eq!(report.points.len(), 4);
    assert_eq!(report.points[0].status, HistoryPointStatus::Ok);
    assert_eq!(report.points[1].status, HistoryPointStatus::Skipped);
    assert!(report.points[1].diagnostic.is_some());
    assert_eq!(report.points[3].status, HistoryPointStatus::Ok);
    assert_eq!(report.skipped_points, 2);
}

#[test]
fn sampling_scales_linearly_with_point_count() {
    let dir = init_ts_repo();
    for i in 1..=6 {
        commit_files(
            dir.path(),
            &[
                (
                    "src/a/index.ts",
                    &format!("import '../b/index';\nexport const a = {i};\n"),
                ),
                ("src/b/index.ts", &format!("export const b = {i};\n")),
            ],
            &format!("step {i}"),
            &format!("2026-0{i}-01T10:00:00Z"),
        );
    }
    let loaded = load_config(None, dir.path()).expect("load");
    let small_opts = HistoryOptions {
        since: "2026-01-01".into(),
        step: HistoryStep::Commit,
        max_points: 2,
        use_cache: false,
        persist_cache: false,
        ..Default::default()
    };
    let large_opts = HistoryOptions {
        max_points: 6,
        ..small_opts.clone()
    };
    let (small, large) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            let r = sample_architecture_history(dir.path(), &loaded, &small_opts).expect("small");
            assert_eq!(r.points.len(), 2);
        },
        || {
            let r = sample_architecture_history(dir.path(), &loaded, &large_opts).expect("large");
            assert_eq!(r.points.len(), 6);
        },
    );
    let ratio = large / small;
    // 3x points should not blow up superlinearly (well below 9x quadratic bound).
    assert!(
        ratio < 8.0,
        "expected linear scaling for 3x points, got ratio {ratio:.2} (small={small:.4}s, large={large:.4}s)"
    );
}
