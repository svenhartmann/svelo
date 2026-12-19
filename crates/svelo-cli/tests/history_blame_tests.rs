use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn svelo(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
        .current_dir(root)
        .args(args)
        .output()
        .expect("run svelo")
}

fn git(root: &Path, args: &[&str], date: Option<&str>) {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args);
    if let Some(ts) = date {
        cmd.env("GIT_AUTHOR_DATE", ts).env("GIT_COMMITTER_DATE", ts);
    }
    let out = cmd.output().expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(extra_toml: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"], None);
    git(
        dir.path(),
        &["config", "user.email", "dev@example.invalid"],
        None,
    );
    git(dir.path(), &["config", "user.name", "Dev User"], None);
    git(dir.path(), &["config", "commit.gpgsign", "false"], None);
    let toml = format!(
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n{extra_toml}"
    );
    fs::write(dir.path().join("svelo.toml"), toml).expect("toml");
    dir
}

fn commit(root: &Path, files: &[(&str, &str)], msg: &str, date: &str) {
    for (rel, body) in files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, body).expect("write");
    }
    git(root, &["add", "-A"], None);
    git(root, &["commit", "-qm", msg], Some(date));
}

#[test]
fn history_cli_table_json_and_trend_interop() {
    let dir = init_repo("");
    commit(
        dir.path(),
        &[
            (
                "src/a/index.ts",
                "import '../b/index';\nexport const a = 1;\n",
            ),
            ("src/b/index.ts", "export const b = 1;\n"),
        ],
        "c1 acyclic",
        "2026-01-10T10:00:00Z",
    );
    commit(
        dir.path(),
        &[(
            "src/b/index.ts",
            "import '../a/index';\nexport const b = 2;\n",
        )],
        "c2 cycle",
        "2026-02-10T10:00:00Z",
    );

    // Foreign format -> exit 2
    let bad = svelo(dir.path(), &["history", ".", "--format", "sarif"]);
    assert_eq!(bad.status.code(), Some(2));

    // Table output
    let table = svelo(
        dir.path(),
        &[
            "history",
            ".",
            "--since",
            "2026-01-01",
            "--step",
            "month",
            "--format",
            "table",
        ],
    );
    assert!(
        table.status.success(),
        "{}",
        String::from_utf8_lossy(&table.stderr)
    );
    let stdout = String::from_utf8(table.stdout).expect("utf8");
    assert!(stdout.contains("DATE") && stdout.contains("HEALTH") && stdout.contains("SCCS"));
    assert!(stdout.contains("semantic: unmeasured"));
    assert!(stdout.contains("computed: 2"));

    // Second run with --format json hits cache and matches expected JSON keys
    let json_out = svelo(
        dir.path(),
        &[
            "history",
            ".",
            "--since",
            "2026-01-01",
            "--step",
            "month",
            "--format",
            "json",
        ],
    );
    assert!(json_out.status.success());
    let doc: Value = serde_json::from_slice(&json_out.stdout).expect("json");
    assert_eq!(doc["points"].as_array().unwrap().len(), 2);
    assert_eq!(doc["cached_points"], 2);
    assert_eq!(doc["computed_points"], 0);
    assert_eq!(doc["semantic_status"], "unmeasured");
    assert_eq!(doc["git"]["shallow"], false);

    // `svelo trend` reads the retroactively generated history immediately
    let trend = svelo(dir.path(), &["trend", ".", "--format", "json"]);
    assert!(trend.status.success());
    let trend_doc: Value = serde_json::from_slice(&trend.stdout).expect("trend json");
    assert_eq!(trend_doc["count"], 2);
}

#[test]
fn blame_cycle_and_blame_finding_cli_cover_all_targets_and_validation() {
    let dir = init_repo(
        "[[layers]]\nname = \"domain\"\ncontains = [\"domain/**\", \"domain\"]\nmay_depend_on = []\n[[layers]]\nname = \"infra\"\ncontains = [\"infra/**\", \"infra\"]\nmay_depend_on = [\"domain\"]\n",
    );
    commit(
        dir.path(),
        &[
            (
                "docker-compose.yml",
                "services:\n  db:\n    image: postgres:16\n  svc-a:\n    build: ./svc-a\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n  svc-b:\n    build: ./svc-b\n    environment:\n      DATABASE_URL: postgres://db:5432/shop\n",
            ),
            ("src/domain/a.ts", "export const a = 1;\n"),
            (
                "src/infra/b.ts",
                "import '../domain/a';\nexport const b = 1;\n",
            ),
            (
                "svc-a/schema.sql",
                "CREATE TABLE orders (id INT PRIMARY KEY);\n",
            ),
            (
                "svc-b/schema.sql",
                "CREATE TABLE items (id INT PRIMARY KEY);\n",
            ),
        ],
        "c1 clean",
        "2026-01-01T10:00:00Z",
    );
    commit(
        dir.path(),
        &[(
            "src/domain/a.ts",
            "import '../infra/b';\nexport const a = 2;\n",
        )],
        "c2 cycle and layer violation",
        "2026-01-05T10:00:00Z",
    );
    commit(
        dir.path(),
        &[(
            "svc-b/app.ts",
            "export const q = \"SELECT id FROM orders\";\n",
        )],
        "c3 shared orders table",
        "2026-01-10T10:00:00Z",
    );

    // Zero or multiple targets -> exit 2
    let none = svelo(dir.path(), &["blame-finding", "."]);
    assert_eq!(none.status.code(), Some(2));
    let two = svelo(
        dir.path(),
        &[
            "blame-finding",
            ".",
            "--cycle",
            "scc-1",
            "--edge",
            "domain->infra",
        ],
    );
    assert_eq!(two.status.code(), Some(2));

    // blame-cycle text
    let bc = svelo(
        dir.path(),
        &[
            "blame-cycle",
            ".",
            "--cycle",
            "scc-1",
            "--since",
            "2026-01-01",
            "--format",
            "text",
        ],
    );
    assert!(
        bc.status.success(),
        "{}",
        String::from_utf8_lossy(&bc.stderr)
    );
    let bc_text = String::from_utf8(bc.stdout).expect("utf8");
    assert!(bc_text.contains("status: found"));
    assert!(bc_text.contains("confidence: exact_transition"));
    assert!(bc_text.contains("c2 cycle and layer violation"));
    assert!(bc_text.contains("domain -> infra (domain/a.ts:1)"));
    assert!(bc_text.contains("limitation:"));

    // blame-finding layer-violation json
    let lv = svelo(
        dir.path(),
        &[
            "blame-finding",
            ".",
            "--layer-violation",
            "domain->infra",
            "--since",
            "2026-01-01",
            "--format",
            "json",
        ],
    );
    assert!(lv.status.success());
    let lv_doc: Value = serde_json::from_slice(&lv.stdout).expect("json");
    assert_eq!(lv_doc["status"], "found");
    assert_eq!(lv_doc["culprit"]["subject"], "c2 cycle and layer violation");

    // blame-finding shared-table json
    let st = svelo(
        dir.path(),
        &[
            "blame-finding",
            ".",
            "--shared-table",
            "orders",
            "--since",
            "2026-01-01",
            "--format",
            "json",
        ],
    );
    assert!(st.status.success());
    let st_doc: Value = serde_json::from_slice(&st.stdout).expect("json");
    assert_eq!(st_doc["status"], "found");
    assert_eq!(st_doc["culprit"]["subject"], "c3 shared orders table");
}
