use std::fs;
use std::path::Path;
use std::process::Command;

use crate::history_git::{
    HistoryStep, RepoContext, TreeMaterializer, iso_week_key, sanitize_subject, validate_git_ref,
    validate_tree_path,
};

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

fn init_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"], None);
    run_git(
        dir.path(),
        &["config", "user.email", "dev@example.invalid"],
        None,
    );
    run_git(dir.path(), &["config", "user.name", "Dev"], None);
    run_git(dir.path(), &["config", "commit.gpgsign", "false"], None);
    dir
}

fn commit_file(root: &Path, rel: &str, content: &str, msg: &str, date: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, content).expect("write");
    run_git(root, &["add", rel], None);
    run_git(root, &["commit", "-qm", msg], Some(date));
}

#[test]
fn rejects_flag_injection_and_invalid_since() {
    let dir = init_repo();
    commit_file(
        dir.path(),
        "src/a.ts",
        "export const a = 1;\n",
        "init",
        "2026-01-15T12:00:00Z",
    );
    let repo = RepoContext::open(dir.path()).expect("open repo");

    for bad_ref in [
        "",
        "-c",
        "--exec=touch /tmp/pwn",
        "--all",
        "HEAD --exec=id",
        "HEAD..main",
        "HEAD\n--all",
    ] {
        assert!(
            validate_git_ref(bad_ref).is_err(),
            "ref {bad_ref:?} should be rejected"
        );
        assert!(
            repo.resolve_commit(bad_ref).is_err(),
            "resolve_commit({bad_ref:?}) should fail"
        );
    }

    assert!(
        repo.sample_commits("HEAD", "--exec=id", HistoryStep::Month, 10)
            .is_err()
    );
    assert!(
        repo.sample_commits("HEAD", "0.days", HistoryStep::Month, 10)
            .is_err()
    );
    assert!(
        repo.sample_commits("HEAD", "2026-01-01", HistoryStep::Month, 0)
            .is_err()
    );
}

#[test]
fn rejects_ntfs_hfs_dot_git_lookalikes_and_parent_traversal() {
    for unsafe_path in [
        ".git/config",
        ".GIT/hooks/pre-commit",
        "sub/.git./x",
        "sub/.git /x",
        "sub/git~1/config",
        "sub/.git::$INDEX_ALLOCATION/x",
        "sub/.g\u{200c}it/x",
        "../outside.ts",
        "/etc/passwd",
    ] {
        assert!(
            validate_tree_path(Path::new(unsafe_path)).is_err(),
            "unsafe path {unsafe_path:?} must be rejected"
        );
    }
    assert!(validate_tree_path(Path::new("src/a.ts")).is_ok());
    assert!(validate_tree_path(Path::new(".gitignore")).is_ok());
}

#[test]
fn incremental_materializer_writes_only_changed_blob_and_leaves_worktree_untouched() {
    let dir = init_repo();
    commit_file(
        dir.path(),
        "src/a.ts",
        "export const a = 1;\n",
        "c1",
        "2026-01-10T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "src/b.ts",
        "export const b = 1;\n",
        "c2",
        "2026-02-10T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "src/c.ts",
        "export const c = 1;\n",
        "c3",
        "2026-03-10T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "src/b.ts",
        "export const b = 2;\n",
        "c4 edit b only",
        "2026-04-10T10:00:00Z",
    );

    // Dirty working tree file + untracked file must remain untouched.
    fs::write(dir.path().join("src/a.ts"), "export const a = 999;\n").expect("dirty");
    fs::write(dir.path().join("src/untracked.ts"), "export const u = 1;\n").expect("untracked");

    let repo = RepoContext::open(dir.path()).expect("open");
    let sampled = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Commit, 20)
        .expect("sample");
    assert_eq!(sampled.commits.len(), 4);

    let mut mat = TreeMaterializer::new(&repo).expect("materializer");
    let s1 = mat.checkout(&sampled.commits[2].sha).expect("checkout c3");
    assert_eq!(s1.blobs_written, 3);
    assert_eq!(s1.total_files, 3);

    // Next commit modifies ONLY src/b.ts -> exactly 1 blob written!
    let s2 = mat.checkout(&sampled.commits[3].sha).expect("checkout c4");
    assert_eq!(s2.blobs_written, 1, "only changed file should be fetched");
    assert_eq!(s2.files_removed, 0);
    assert_eq!(s2.total_files, 3);
    assert_eq!(
        fs::read_to_string(mat.work_root().join("src/b.ts")).expect("read b"),
        "export const b = 2;\n"
    );

    // Going backwards removes files not present in c1.
    let s3 = mat.checkout(&sampled.commits[0].sha).expect("checkout c1");
    assert_eq!(s3.blobs_written, 0, "a.ts already materialized");
    assert_eq!(s3.files_removed, 2);
    assert!(!mat.work_root().join("src/b.ts").exists());

    // Working tree and .git/worktrees completely untouched.
    assert_eq!(
        fs::read_to_string(dir.path().join("src/a.ts")).expect("dirty still there"),
        "export const a = 999;\n"
    );
    assert!(dir.path().join("src/untracked.ts").exists());
    assert!(
        !dir.path().join(".git/worktrees").exists(),
        ".git/worktrees must never be created"
    );
}

#[test]
fn sampling_strategies_month_week_tag_and_downsampling() {
    let dir = init_repo();
    commit_file(
        dir.path(),
        "a.ts",
        "export const v = 1;\n",
        "jan-1",
        "2026-01-05T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "a.ts",
        "export const v = 2;\n",
        "jan-2",
        "2026-01-20T10:00:00Z",
    );
    run_git(dir.path(), &["tag", "v0.1.0"], None);
    commit_file(
        dir.path(),
        "a.ts",
        "export const v = 3;\n",
        "feb-1",
        "2026-02-03T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "a.ts",
        "export const v = 4;\n",
        "feb-2",
        "2026-02-17T10:00:00Z",
    );
    run_git(dir.path(), &["tag", "-a", "v0.2.0", "-m", "release"], None);
    commit_file(
        dir.path(),
        "a.ts",
        "export const v = 5;\n",
        "mar-1",
        "2026-03-04T10:00:00Z",
    );

    let repo = RepoContext::open(dir.path()).expect("open");

    let monthly = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Month, 24)
        .expect("month");
    assert_eq!(monthly.commits.len(), 3);
    assert_eq!(monthly.commits[0].subject, "jan-2");
    assert_eq!(monthly.commits[1].subject, "feb-2");
    assert_eq!(monthly.commits[2].subject, "mar-1");
    assert!(!monthly.evidence.downsampled);

    let weekly = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Week, 24)
        .expect("week");
    assert_eq!(weekly.commits.len(), 5);

    let tagged = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Tag, 24)
        .expect("tag");
    assert_eq!(tagged.commits.len(), 3);
    assert_eq!(tagged.commits[0].tag.as_deref(), Some("v0.1.0"));
    assert_eq!(tagged.commits[1].tag.as_deref(), Some("v0.2.0"));
    assert_eq!(tagged.commits[2].subject, "mar-1");

    let down = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Commit, 3)
        .expect("downsample");
    assert_eq!(down.commits.len(), 3);
    assert!(down.evidence.downsampled);
    assert_eq!(down.commits[0].subject, "jan-1");
    assert_eq!(down.commits[2].subject, "mar-1");
}

#[test]
fn detects_shallow_clone_and_records_diagnostic() {
    let origin = init_repo();
    commit_file(
        origin.path(),
        "a.ts",
        "export const a = 1;\n",
        "c1",
        "2026-01-01T10:00:00Z",
    );
    commit_file(
        origin.path(),
        "a.ts",
        "export const a = 2;\n",
        "c2",
        "2026-02-01T10:00:00Z",
    );

    let shallow_parent = tempfile::tempdir().expect("tempdir");
    let clone_path = shallow_parent.path().join("shallow");
    let url = format!("file://{}", origin.path().display());
    let output = Command::new("git")
        .args(["clone", "--quiet", "--depth", "1", &url])
        .arg(&clone_path)
        .output()
        .expect("git clone");
    assert!(
        output.status.success(),
        "clone failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let repo = RepoContext::open(&clone_path).expect("open shallow");
    assert!(repo.shallow);
    let sampled = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Commit, 10)
        .expect("sample");
    assert!(sampled.evidence.shallow);
    assert!(
        sampled
            .evidence
            .diagnostics
            .iter()
            .any(|d| d.contains("shallow"))
    );
}

#[test]
fn iso_week_and_subject_sanitization_behave_deterministically() {
    // 2020-12-31T12:00:00Z = 1609416000 -> 2020-W53
    assert_eq!(iso_week_key(1_609_416_000), "2020-W53");
    // 2021-01-04T12:00:00Z = 1609761600 -> 2021-W01
    assert_eq!(iso_week_key(1_609_761_600), "2021-W01");
    let clean = sanitize_subject("feat:\x1b[31m hello\n\tworld  ");
    assert_eq!(clean, "feat: [31m hello world");
    let long = "x".repeat(300);
    assert_eq!(sanitize_subject(&long).chars().count(), 200);
}

#[test]
fn materializer_skips_symlinks_and_enforces_size_limit_without_breaking_subsequent_commits() {
    let dir = init_repo();
    commit_file(
        dir.path(),
        "src/small.ts",
        "export const s = 1;\n",
        "small",
        "2026-01-01T10:00:00Z",
    );
    commit_file(
        dir.path(),
        "src/big.ts",
        &"x".repeat(2048),
        "big",
        "2026-01-02T10:00:00Z",
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("small.ts", dir.path().join("src/link.ts")).expect("symlink");
        run_git(dir.path(), &["add", "src/link.ts"], None);
        run_git(
            dir.path(),
            &["commit", "-qm", "with symlink"],
            Some("2026-01-03T10:00:00Z"),
        );
    }

    let repo = RepoContext::open(dir.path()).expect("open");
    let sampled = repo
        .sample_commits("HEAD", "2026-01-01", HistoryStep::Commit, 10)
        .expect("sample");

    let mut limited = TreeMaterializer::new_with_limits(&repo, 100, 1024).expect("mat");
    assert!(limited.checkout(&sampled.commits[0].sha).is_ok());
    assert!(
        limited.checkout(&sampled.commits[1].sha).is_err(),
        "commit exceeding byte budget must fail"
    );
    // Recover cleanly on a subsequent small commit (cat-file batch respawns).
    assert!(limited.checkout(&sampled.commits[0].sha).is_ok());

    #[cfg(unix)]
    {
        let mut full = TreeMaterializer::new(&repo).expect("full mat");
        full.checkout(&sampled.commits[2].sha)
            .expect("checkout symlink commit");
        assert!(full.work_root().join("src/small.ts").exists());
        assert!(
            !full.work_root().join("src/link.ts").exists(),
            "git symlink blobs (120000) must be skipped"
        );
    }

    let files = repo
        .diff_tree_files(Some(&sampled.commits[0].sha), &sampled.commits[1].sha)
        .expect("diff-tree");
    assert_eq!(files, vec!["src/big.ts"]);
}
