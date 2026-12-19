//! Integration tests for `svelo check --changed <FILE>...` (ADR 0031 T06).

use std::fs;
use std::process::Command;

use serde_json::Value;

fn svelo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
}

fn clean_ts_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/app")).unwrap();
    fs::create_dir_all(dir.path().join("src/lib")).unwrap();
    fs::write(
        dir.path().join("src/app/one.ts"),
        "import { two } from '../lib/two';\nexport const one = two;\n",
    )
    .unwrap();
    fs::write(dir.path().join("src/lib/two.ts"), "export const two = 2;\n").unwrap();
    fs::write(
        dir.path().join("svelo.toml"),
        "[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n",
    )
    .unwrap();
    dir
}

#[test]
fn check_changed_rejects_measure_zones_and_skips_cold_cache_under_budget() {
    let dir = clean_ts_repo();
    let root = dir.path().to_str().unwrap();

    let conflict = svelo()
        .args([
            "check",
            root,
            "--changed",
            "src/lib/two.ts",
            "--measure-zones",
        ])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));

    let cold_budget = svelo()
        .args([
            "--format",
            "json",
            "check",
            root,
            "--changed",
            "src/lib/two.ts",
            "--budget-ms",
            "300",
        ])
        .output()
        .unwrap();
    assert_eq!(cold_budget.status.code(), Some(0));
    let cold_v: Value = serde_json::from_slice(&cold_budget.stdout).unwrap();
    assert_eq!(cold_v["status"], "cold_cache_skipped");
    assert!(cold_v["hint"].as_str().unwrap_or("").contains("svelo scan"));
}

#[test]
fn check_changed_warms_cold_cache_and_detects_new_cycle() {
    let dir = clean_ts_repo();
    let root = dir.path().to_str().unwrap();

    let warm = svelo()
        .args([
            "--format",
            "json",
            "check",
            root,
            "--changed",
            "src/lib/two.ts",
        ])
        .output()
        .unwrap();
    assert_eq!(warm.status.code(), Some(0));
    let warm_v: Value = serde_json::from_slice(&warm.stdout).unwrap();
    assert_eq!(warm_v["status"], "pass");
    assert_eq!(warm_v["scope"], "full_fallback");

    fs::write(
        dir.path().join("src/lib/two.ts"),
        "import { one } from '../app/one';\nexport const two = one;\n",
    )
    .unwrap();
    let fail = svelo()
        .args([
            "--format",
            "json",
            "check",
            root,
            "--changed",
            "src/lib/two.ts",
        ])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    let fail_v: Value = serde_json::from_slice(&fail.stdout).unwrap();
    assert_eq!(fail_v["status"], "fail");
    assert_eq!(fail_v["scope"], "incremental_imports_only");
    assert_eq!(fail_v["semantic_status"], "skipped_fast_hook");
    assert!(!fail_v["new_findings"].as_array().unwrap().is_empty());
}
