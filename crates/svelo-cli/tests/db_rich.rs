//! Integration tests for `svelo db sync --rich` and `[store] rich_sync = true`
//! (ADR 0035, R1).
//!
//! Slim builds (`#[cfg(not(feature = "db"))]`) verify that `--rich` parses cleanly
//! and exits with usage code 2 and the exact `NO_DB_MSG` build hint.
//! DB builds (`#[cfg(feature = "db")]`) verify full multi-layer sync and openCypher
//! queries across files, types/inheritance, methods/loop depth, call graphs,
//! services/self-calls, database tables, and preserved snapshots.

#[cfg(feature = "db")]
use std::fs;
#[cfg(feature = "db")]
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
#[cfg(feature = "db")]
use serde_json::Value;
#[cfg(feature = "db")]
use svelo_engine::core::CanonicalPath;
use tempfile::{TempDir, tempdir};

#[cfg(not(feature = "db"))]
const NO_DB_MSG: &str =
    "built without the 'db' feature — install svelo-full or build with --features db";

#[cfg(feature = "db")]
fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
        .canonical()
        .unwrap_or_else(|err| panic!("fixture {rel}: {err}"))
}

#[cfg(feature = "db")]
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create dir");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

#[cfg(feature = "db")]
fn copy_fixture(rel: &str) -> TempDir {
    let dir = tempdir().expect("temp dir");
    copy_tree(&fixture_path(rel), dir.path());
    dir
}

fn svelo(dir: &TempDir, args: &[&str]) -> Output {
    Command::cargo_bin("svelo")
        .expect("svelo binary")
        .current_dir(dir.path())
        .args(args)
        .output()
        .expect("run svelo")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[cfg(feature = "db")]
fn run_git(dir: &Path, args: &[&str], env: &[(&str, &str)]) {
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(dir).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(feature = "db")]
fn init_git_with_history(dir: &Path, tracked_file: &str) {
    run_git(dir, &["init", "--quiet"], &[]);
    run_git(dir, &["config", "commit.gpgsign", "false"], &[]);
    run_git(dir, &["config", "user.name", "Alice"], &[]);
    run_git(dir, &["config", "user.email", "alice@example.invalid"], &[]);
    run_git(dir, &["add", "--all"], &[]);
    run_git(
        dir,
        &["commit", "--quiet", "-m", "initial"],
        &[
            ("GIT_AUTHOR_DATE", "2025-01-01T12:00:00+0000"),
            ("GIT_COMMITTER_DATE", "2025-01-01T12:00:00+0000"),
        ],
    );

    let full = dir.join(tracked_file);
    let mut text = fs::read_to_string(&full).expect("read tracked file");
    text.push_str("\n# second commit touch\n");
    fs::write(&full, text).expect("write tracked file");
    run_git(dir, &["add", tracked_file], &[]);
    run_git(
        dir,
        &[
            "-c",
            "user.name=Bob",
            "-c",
            "user.email=bob@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "second touch",
        ],
        &[
            ("GIT_AUTHOR_DATE", "2025-01-11T12:00:00+0000"),
            ("GIT_COMMITTER_DATE", "2025-01-11T12:00:00+0000"),
        ],
    );
}

#[cfg(feature = "db")]
fn query_json(dir: &TempDir, db: &Path, cypher: &str) -> Value {
    let out = svelo(
        dir,
        &[
            "db",
            "query",
            cypher,
            "--db",
            db.to_str().expect("utf-8 db path"),
            "--limit",
            "100",
            "--format",
            "json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "query failed ({cypher}): {}",
        stderr(&out)
    );
    serde_json::from_str(&stdout(&out)).expect("valid json output")
}

#[cfg(not(feature = "db"))]
#[test]
fn slim_build_db_sync_rich_parses_and_exits_with_usage_hint() {
    let dir = tempdir().expect("temp dir");
    let out = svelo(&dir, &["db", "sync", "--rich"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit 2, stderr: {}",
        stderr(&out)
    );
    assert_eq!(stderr(&out), format!("{NO_DB_MSG}\n"));
    assert!(stdout(&out).is_empty(), "stdout: {}", stdout(&out));
}

#[cfg(feature = "db")]
#[test]
fn db_sync_rich_populates_loops_calls_tables_file_metrics_and_preserves_snapshots() {
    let dir = copy_fixture("fixtures/deep-analysis/n-plus-one/python-shop");
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[rules]\ndeny_cycles = \"off\"\n[review]\ngit_since = \"2020-01-01\"\n",
    )
    .expect("write svelo.toml");
    init_git_with_history(dir.path(), "orders/app.py");

    let db = dir.path().join("rich.db");
    let db_str = db.to_str().expect("utf-8 path");

    let sync1 = svelo(&dir, &["db", "sync", ".", "--rich", "--db", db_str]);
    assert_eq!(
        sync1.status.code(),
        Some(0),
        "rich sync failed: {}",
        stderr(&sync1)
    );
    let summary = stdout(&sync1);
    for token in [
        "modules", "edges", "files", "types", "methods", "services", "tables",
    ] {
        assert!(
            summary.contains(token),
            "expected '{token}' in rich sync summary: {summary}"
        );
    }

    // 1. Interprocedural loop depth propagation & unmeasured language honesty.
    let methods = query_json(
        &dir,
        &db,
        "MATCH (m:method) WHERE m.name IN ['outer_nested', 'inner_nested', 'normalize_tag'] \
         RETURN m.name, m.loop_depth, m.transitive_loop_depth ORDER BY m.name",
    );
    assert_eq!(
        methods["rows"],
        serde_json::json!([
            ["inner_nested", 1, 1],
            ["normalize_tag", 0, 0],
            ["outer_nested", 1, 2],
        ]),
        "unexpected method loop depths: {methods}"
    );

    let php_methods = query_json(
        &dir,
        &db,
        "MATCH (m:method) WHERE m.name = 'legacy_batch' \
         RETURN m.name, m.loop_depth, m.transitive_loop_depth",
    );
    for row in php_methods["rows"].as_array().expect("rows") {
        assert_eq!(
            row[1],
            Value::Null,
            "unmeasured PHP loop_depth must be null: {row}"
        );
        assert_eq!(
            row[2],
            Value::Null,
            "unmeasured PHP transitive_loop_depth must be null: {row}"
        );
    }

    // 2. Call-graph traversal and call-site loop depth.
    let call_chains = query_json(
        &dir,
        &db,
        "MATCH (a:method)-[c:calls*1..4]->(b:method) \
         WHERE a.name = 'outer_nested' RETURN a.name, b.name",
    );
    let chain_rows = call_chains["rows"].as_array().expect("chain rows");
    assert!(
        chain_rows
            .iter()
            .any(|row| row[0] == "outer_nested" && row[1] == "inner_nested"),
        "expected outer_nested -> inner_nested call chain: {call_chains}"
    );

    let loop_calls = query_json(
        &dir,
        &db,
        "MATCH (a:method)-[c:calls]->(b:method) WHERE c.in_loop_depth > 0 \
         RETURN a.name, b.name, c.in_loop_depth ORDER BY a.name, b.name",
    );
    let loop_call_rows = loop_calls["rows"].as_array().expect("loop call rows");
    assert!(
        loop_call_rows
            .iter()
            .any(|r| r[0] == "outer_nested" && r[1] == "inner_nested" && r[2] == 1),
        "expected outer_nested -> inner_nested with in_loop_depth = 1: {loop_calls}"
    );
    assert!(
        loop_call_rows
            .iter()
            .any(|r| r[0] == "indirect_n_plus_one" && r[1] == "fetch_line_items" && r[2] == 1),
        "expected indirect_n_plus_one -> fetch_line_items with in_loop_depth = 1: {loop_calls}"
    );

    // 3. Service-to-table accesses.
    let tables = query_json(
        &dir,
        &db,
        "MATCH (s:service)-[r:accesses_table]->(t:db_table) \
         RETURN s.name, t.name, r.mode ORDER BY t.name",
    );
    let table_names: Vec<&str> = tables["rows"]
        .as_array()
        .expect("table rows")
        .iter()
        .filter_map(|row| row[1].as_str())
        .collect();
    for expected in ["customers", "items", "line_items", "settings"] {
        assert!(
            table_names.contains(&expected),
            "expected table '{expected}' in {tables}"
        );
    }

    // 4. File metrics from ReviewSources and knowledge_metrics.
    let files = query_json(
        &dir,
        &db,
        "MATCH (f:file) WHERE f.path CONTAINS 'app.py' \
         RETURN f.path, f.loc, f.churn, f.contributors, f.bus_factor_50, f.active_days",
    );
    let file_rows = files["rows"].as_array().expect("file rows");
    assert_eq!(file_rows.len(), 1, "expected single app.py row: {files}");
    let frow = file_rows[0].as_array().expect("row");
    assert!(frow[1].as_i64().is_some_and(|v| v > 0), "loc: {frow:?}");
    assert_eq!(frow[2].as_i64(), Some(2), "churn: {frow:?}");
    assert_eq!(frow[3].as_i64(), Some(2), "contributors: {frow:?}");
    assert_eq!(frow[4].as_i64(), Some(1), "bus_factor_50: {frow:?}");
    assert_eq!(frow[5].as_i64(), Some(10), "active_days: {frow:?}");

    // 5. Snapshot rows are preserved across repeated `db sync --rich` runs.
    let extra = dir.path().join("orders/app.py");
    let mut text = fs::read_to_string(&extra).expect("read app.py");
    text.push_str("# third commit\n");
    fs::write(&extra, text).expect("write app.py");
    run_git(dir.path(), &["add", "orders/app.py"], &[]);
    run_git(
        dir.path(),
        &["commit", "--quiet", "-m", "third touch"],
        &[
            ("GIT_AUTHOR_DATE", "2025-01-12T12:00:00+0000"),
            ("GIT_COMMITTER_DATE", "2025-01-12T12:00:00+0000"),
        ],
    );

    let sync2 = svelo(&dir, &["db", "sync", ".", "--rich", "--db", db_str]);
    assert_eq!(
        sync2.status.code(),
        Some(0),
        "second rich sync failed: {}",
        stderr(&sync2)
    );
    let snaps = query_json(&dir, &db, "MATCH (s:snapshot) RETURN s.id ORDER BY s.id");
    let snap_rows = snaps["rows"].as_array().expect("snapshot rows");
    assert_eq!(
        snap_rows.len(),
        2,
        "repeated db sync --rich must preserve previous snapshot rows: {snaps}"
    );
}

#[cfg(feature = "db")]
#[test]
fn db_sync_rich_config_inheritance_and_service_self_calls() {
    // Part 1: `[store] rich_sync = true` triggers rich sync without `--rich`,
    // and populates `file -> type -> method` and `[:extends*]`.
    let py_dir = tempdir().expect("tempdir");
    fs::create_dir_all(py_dir.path().join("src")).expect("mkdir src");
    fs::write(
        py_dir.path().join("src/orders.py"),
        "class BaseOrder:\n    def base_op(self):\n        return 1\n\n\
         class StandardOrder(BaseOrder):\n    def std_op(self):\n        return self.base_op()\n\n\
         class VipOrder(StandardOrder):\n    def vip_op(self):\n        return self.std_op()\n",
    )
    .expect("write orders.py");
    fs::write(
        py_dir.path().join("svelo.toml"),
        "derive_layers = false\n[rules]\ndeny_cycles = \"off\"\n[store]\nrich_sync = true\n",
    )
    .expect("write config");

    let py_db = py_dir.path().join("py.db");
    let sync = svelo(
        &py_dir,
        &["db", "sync", ".", "--db", py_db.to_str().expect("utf-8")],
    );
    assert_eq!(sync.status.code(), Some(0), "stderr: {}", stderr(&sync));
    assert!(
        stdout(&sync).contains("types") && stdout(&sync).contains("methods"),
        "expected rich sync summary from config rich_sync = true: {}",
        stdout(&sync)
    );

    let inh = query_json(
        &py_dir,
        &py_db,
        "MATCH (sub:type)-[:extends*1..3]->(base:type) \
         RETURN sub.name, base.name ORDER BY sub.name, base.name",
    );
    assert_eq!(
        inh["rows"],
        serde_json::json!([
            ["StandardOrder", "BaseOrder"],
            ["VipOrder", "BaseOrder"],
            ["VipOrder", "StandardOrder"],
        ]),
        "unexpected inheritance traversal: {inh}"
    );

    let decls = query_json(
        &py_dir,
        &py_db,
        "MATCH (f:file)-[:declares_type]->(t:type)-[:declares_method]->(m:method) \
         WHERE t.name = 'VipOrder' RETURN f.path, f.loc, t.name, m.name",
    );
    let decl_rows = decls["rows"].as_array().expect("decl rows");
    assert_eq!(decl_rows.len(), 1, "expected VipOrder declaration: {decls}");
    assert!(
        decl_rows[0][0]
            .as_str()
            .is_some_and(|p| p.ends_with("orders.py")),
        "file path: {decl_rows:?}"
    );
    assert!(
        decl_rows[0][1].as_i64().is_some_and(|loc| loc > 0),
        "declaring file must carry real loc (no duplicate empty file node): {decl_rows:?}"
    );

    // Part 2: Service self-call edge on `direct-self-call` fixture.
    let svc_dir = copy_fixture("fixtures/deep-analysis/service-coupling/direct-self-call");
    let svc_db = svc_dir.path().join("svc.db");
    let svc_sync = svelo(
        &svc_dir,
        &[
            "db",
            "sync",
            ".",
            "--rich",
            "--db",
            svc_db.to_str().expect("utf-8"),
        ],
    );
    assert_eq!(
        svc_sync.status.code(),
        Some(0),
        "svc sync failed: {}",
        stderr(&svc_sync)
    );

    let self_calls = query_json(
        &svc_dir,
        &svc_db,
        "MATCH (a:service)-[r:calls_service]->(b:service) \
         WHERE r.self_call = true RETURN a.name, b.name, r.kind",
    );
    let sc_rows = self_calls["rows"].as_array().expect("self call rows");
    assert!(
        !sc_rows.is_empty(),
        "expected self_call = true edge in direct-self-call fixture: {self_calls}"
    );
    assert!(
        sc_rows.iter().all(|row| row[0] == row[1]),
        "self_call edge must have a.name == b.name: {self_calls}"
    );
}

#[cfg(feature = "db")]
#[test]
fn plain_db_sync_preserves_exact_existing_output_and_skips_rich_tables() {
    let dir = copy_fixture("fixtures/rs-clean");
    let db = dir.path().join("plain.db");
    let sync = svelo(
        &dir,
        &["db", "sync", ".", "--db", db.to_str().expect("utf-8")],
    );
    assert_eq!(sync.status.code(), Some(0), "stderr: {}", stderr(&sync));
    let expected = format!("synced 11 modules and 7 edges to {}\n", db.display());
    assert_eq!(stdout(&sync), expected);

    let files = query_json(&dir, &db, "MATCH (f:file) RETURN count(f)");
    assert_eq!(files["rows"], serde_json::json!([[0]]));
}
