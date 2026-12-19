//! `svelo review --format pr-comment` (R27): the Markdown comment
//! diffs the base priority report against the working tree and can be
//! written to `.svelo/reports/pr-comment.md`.

use std::{fs, path::Path};

use assert_cmd::Command;
use tempfile::tempdir;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture() -> tempfile::TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("svelo.toml"), "").expect("config");
    fs::create_dir(dir.path().join("src")).expect("src");
    fs::write(dir.path().join("src/a.ts"), "import './b';\n").expect("a");
    fs::write(dir.path().join("src/b.ts"), "import './a';\n").expect("b");
    git(dir.path(), &["init", "--quiet", "--template=", "."]);
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "--quiet",
            "-m",
            "base",
        ],
    );
    dir
}

#[test]
fn pr_comment_diffs_working_tree_against_base_and_writes_out() {
    let dir = fixture();
    // Uncommitted second cycle: the PR adds it, base does not have it.
    fs::write(dir.path().join("src/c.ts"), "import './d';\n").expect("c");
    fs::write(dir.path().join("src/d.ts"), "import './c';\n").expect("d");

    let output = Command::cargo_bin("svelo")
        .expect("binary")
        .args(["review", "--format", "pr-comment", "--base", "HEAD"])
        .current_dir(dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).expect("utf-8 stdout");
    assert!(stdout.starts_with("## Architektur-Review"), "{stdout}");
    assert!(stdout.contains("### Neue Befunde seit base"), "{stdout}");
    assert!(
        !stdout.contains("Keine neuen Befunde gegenüber base."),
        "the new c/d cycle must show up:\n{stdout}"
    );
    assert!(
        stdout.contains("Keine akzeptierten Risiken registriert."),
        "{stdout}"
    );

    // `--out` without a value takes the documented default path.
    Command::cargo_bin("svelo")
        .expect("binary")
        .args([
            "review",
            "--format",
            "pr-comment",
            "--base",
            "HEAD",
            "--out",
            "--quiet",
        ])
        .current_dir(dir.path())
        .assert()
        .success();
    let written =
        fs::read_to_string(dir.path().join(".svelo/reports/pr-comment.md")).expect("written");
    assert_eq!(written, stdout);
}

#[test]
fn pr_comment_without_base_is_a_usage_error() {
    let dir = fixture();
    Command::cargo_bin("svelo")
        .expect("binary")
        .args(["review", "--format", "pr-comment"])
        .current_dir(dir.path())
        .assert()
        .failure()
        .code(2);
}

/// `--out` and its default `.svelo/reports/pr-comment.md` must not
/// follow a committed symlink to a file outside the project.
#[cfg(unix)]
#[test]
fn pr_comment_out_refuses_to_write_through_a_symlink() {
    let dir = fixture();
    let outside = tempdir().expect("outside");
    let victim = outside.path().join("victim.txt");
    fs::write(&victim, "precious\n").expect("victim");
    let run = |args: &[&str]| {
        Command::cargo_bin("svelo")
            .expect("binary")
            .args([
                "review",
                "--format",
                "pr-comment",
                "--base",
                "HEAD",
                "--quiet",
            ])
            .args(args)
            .current_dir(dir.path())
            .assert()
    };
    // Default path, with the file itself a symlink ...
    fs::create_dir_all(dir.path().join(".svelo/reports")).expect("reports");
    let default = dir.path().join(".svelo/reports/pr-comment.md");
    std::os::unix::fs::symlink(&victim, &default).expect("symlink");
    run(&["--out"]).failure();
    // ... or its directory: .svelo/reports -> outside.
    fs::remove_file(&default).expect("remove");
    fs::remove_dir(dir.path().join(".svelo/reports")).expect("rmdir");
    std::os::unix::fs::symlink(outside.path(), dir.path().join(".svelo/reports"))
        .expect("dir symlink");
    run(&["--out"]).failure();
    assert!(!outside.path().join("pr-comment.md").exists());
    // An explicit --out that is a symlink.
    std::os::unix::fs::symlink(&victim, dir.path().join("comment.md")).expect("symlink");
    run(&["--out", "comment.md"]).failure();
    assert_eq!(fs::read_to_string(&victim).expect("victim"), "precious\n");
    // An explicit path outside the project stays allowed (documented).
    let chosen = outside.path().join("chosen.md");
    run(&["--out", chosen.to_str().expect("utf-8")]).success();
    assert!(
        fs::read_to_string(&chosen)
            .expect("written")
            .starts_with("## Architektur-Review")
    );
}

const DIAGRAM_CONFIG: &str = "\
derive_layers = false
[project]
source_roots = [\"src\"]
languages = [\"ts\"]
exclude = []
[modules]
depth = 0
[rules]
deny_cycles = \"module\"
max_scc_size = 100
";

fn diagram_fixture() -> tempfile::TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("svelo.toml"), DIAGRAM_CONFIG).expect("config");
    svelo_engine::load_config(None, dir.path()).expect("fixture config parses cleanly");
    for module in ["app", "domain", "infra"] {
        fs::create_dir_all(dir.path().join("src").join(module)).expect("mkdir module");
    }
    fs::write(
        dir.path().join("src/app/index.ts"),
        "import { m } from '../domain/model';\nexport const run = () => m;\n",
    )
    .expect("app");
    fs::write(
        dir.path().join("src/domain/model.ts"),
        "export const m = 1;\n",
    )
    .expect("domain");
    fs::write(dir.path().join("src/infra/db.ts"), "export const db = 2;\n").expect("infra");
    git(dir.path(), &["init", "--quiet", "--template=", "."]);
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "--quiet",
            "-m",
            "base",
        ],
    );
    dir
}

fn extract_mermaid_block(markdown: &str) -> Option<&str> {
    let marker = "```mermaid\n";
    let start = markdown.find(marker)? + marker.len();
    let rest = &markdown[start..];
    let end = rest.find("\n```")?;
    Some(&rest[..end])
}

fn mermaid_node_id<'a>(diagram: &'a str, label: &str) -> Option<&'a str> {
    let suffix = format!("[\"{label}\"]");
    diagram
        .lines()
        .find_map(|line| line.trim().strip_suffix(&suffix))
}

fn run_pr_comment(dir: &Path, extra_args: &[&str]) -> String {
    let output = Command::cargo_bin("svelo")
        .expect("binary")
        .args(["review", "--format", "pr-comment"])
        .args(extra_args)
        .current_dir(dir)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).expect("utf-8 stdout")
}

#[test]
fn pr_comment_includes_mermaid_delta_diagram_for_new_edge_by_default() {
    let dir = diagram_fixture();
    fs::write(
        dir.path().join("src/app/index.ts"),
        "import { m } from '../domain/model';\nimport { db } from '../infra/db';\nexport const run = () => m + db;\n",
    )
    .expect("add app -> infra edge");

    let first = run_pr_comment(dir.path(), &["--base", "HEAD"]);
    let second = run_pr_comment(dir.path(), &["--base", "HEAD"]);
    assert_eq!(
        first, second,
        "PR comment with diagram must be deterministic"
    );
    assert!(first.contains("### Abhängigkeits-Delta"), "{first}");
    let diagram =
        extract_mermaid_block(&first).unwrap_or_else(|| panic!("missing mermaid block:\n{first}"));
    assert!(diagram.starts_with("flowchart LR\n"), "{diagram}");
    let app_id = mermaid_node_id(diagram, "app").expect("app node in diagram");
    let infra_id = mermaid_node_id(diagram, "infra").expect("infra node in diagram");
    assert!(
        diagram.contains(&format!("  {app_id} --> {infra_id}")),
        "new edge app -> infra missing from diagram:\n{diagram}"
    );
    assert!(
        diagram.contains("stroke:#16a34a"),
        "new non-violating edge must be styled green:\n{diagram}"
    );
}

#[test]
fn pr_comment_no_diagram_flag_suppresses_mermaid_block() {
    let dir = diagram_fixture();
    fs::write(
        dir.path().join("src/app/index.ts"),
        "import { m } from '../domain/model';\nimport { db } from '../infra/db';\nexport const run = () => m + db;\n",
    )
    .expect("add app -> infra edge");

    let without_diagram = run_pr_comment(dir.path(), &["--base", "HEAD", "--no-diagram"]);
    assert!(
        without_diagram.starts_with("## Architektur-Review"),
        "{without_diagram}"
    );
    assert!(
        !without_diagram.contains("```mermaid"),
        "--no-diagram must suppress the Mermaid block:\n{without_diagram}"
    );
    assert!(
        !without_diagram.contains("### Abhängigkeits-Delta"),
        "--no-diagram must suppress the delta heading:\n{without_diagram}"
    );

    let with_diagram = run_pr_comment(dir.path(), &["--base", "HEAD"]);
    assert!(
        with_diagram.contains("```mermaid"),
        "default run on the same delta must emit the Mermaid block:\n{with_diagram}"
    );

    Command::cargo_bin("svelo")
        .expect("binary")
        .args([
            "review",
            "--format",
            "pr-comment",
            "--base",
            "HEAD",
            "--no-diagram",
            "--out",
            "--quiet",
        ])
        .current_dir(dir.path())
        .assert()
        .success();
    let written =
        fs::read_to_string(dir.path().join(".svelo/reports/pr-comment.md")).expect("written");
    assert_eq!(written, without_diagram);
}

#[test]
fn pr_comment_zero_delta_commit_omits_mermaid_diagram() {
    let dir = diagram_fixture();
    fs::write(
        dir.path().join("src/app/index.ts"),
        "import { m } from '../domain/model';\nimport { db } from '../infra/db';\nexport const run = () => m + db;\n",
    )
    .expect("add app -> infra edge");
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "--quiet",
            "-m",
            "add infra edge",
        ],
    );

    let against_prev = run_pr_comment(dir.path(), &["--base", "HEAD~1"]);
    assert!(
        against_prev.contains("```mermaid"),
        "non-empty commit delta against HEAD~1 must emit diagram:\n{against_prev}"
    );

    let zero_delta = run_pr_comment(dir.path(), &["--base", "HEAD"]);
    assert!(
        !zero_delta.contains("```mermaid"),
        "0-delta commit must not emit a Mermaid block:\n{zero_delta}"
    );
    assert!(
        !zero_delta.contains("### Abhängigkeits-Delta"),
        "0-delta commit must not emit the delta heading:\n{zero_delta}"
    );

    let zero_delta_no_diagram = run_pr_comment(dir.path(), &["--base", "HEAD", "--no-diagram"]);
    assert_eq!(
        zero_delta, zero_delta_no_diagram,
        "0-delta output must be byte-identical with and without --no-diagram"
    );
}

#[test]
fn pr_comment_diagram_caps_large_delta_at_30_edges_with_overflow_notice() {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("svelo.toml"), DIAGRAM_CONFIG).expect("config");
    svelo_engine::load_config(None, dir.path()).expect("fixture config parses cleanly");
    fs::create_dir_all(dir.path().join("src/app")).expect("mkdir app");
    fs::write(dir.path().join("src/app/index.ts"), "export const v = 0;\n").expect("app");
    for i in 0..35 {
        let mod_dir = dir.path().join(format!("src/m{i:02}"));
        fs::create_dir_all(&mod_dir).expect("mkdir leaf");
        fs::write(
            mod_dir.join("leaf.ts"),
            format!("export const v{i} = {i};\n"),
        )
        .expect("leaf");
    }
    git(dir.path(), &["init", "--quiet", "--template=", "."]);
    git(dir.path(), &["add", "-A"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "--quiet",
            "-m",
            "base",
        ],
    );

    let imports: String = (0..35)
        .map(|i| format!("import {{ v{i} }} from '../m{i:02}/leaf';\n"))
        .collect();
    let sum: String = (0..35)
        .map(|i| format!("v{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    fs::write(
        dir.path().join("src/app/index.ts"),
        format!("{imports}export const total = {sum};\n"),
    )
    .expect("write 35 imports");

    let stdout = run_pr_comment(dir.path(), &["--base", "HEAD"]);
    let diagram = extract_mermaid_block(&stdout)
        .unwrap_or_else(|| panic!("missing mermaid block:\n{stdout}"));
    let edge_count = diagram
        .lines()
        .filter(|line| line.contains(" --> ") || line.contains(" -.-> "))
        .count();
    assert_eq!(edge_count, 30, "diagram must cap at 30 edges:\n{diagram}");
    assert!(
        stdout.contains("5 weitere Kanten ausgeblendet (Limit: 30)"),
        "overflow notice missing:\n{stdout}"
    );
}
