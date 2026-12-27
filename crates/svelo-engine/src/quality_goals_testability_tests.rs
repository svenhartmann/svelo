//! End-to-end tests for Rust out-of-line `#[cfg(test)] mod` exclusion and
//! bounded, symlink-safe disk `tests/*.rs` discovery in `TestabilitySignals`.
//!
//! Kept in a sibling test file because `quality_goals_static_tests.rs` is
//! already at the 20-function module compactness ceiling. Imports target
//! sibling submodules directly (never `super::*` or `crate::*` re-exports
//! from `lib.rs`) to preserve `deny_cycles = "file"`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use svelo_core::{
    ArchitectureGoal, Config, GoalAssessment, Graph, GraphBuilder, NodeId,
    QualityAttribute as Attr, QualitySubAttribute as Sub, Ref,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::quality_goals::quality_goal_assessment;

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn add_edge(b: &mut GraphBuilder, from: NodeId, to: NodeId) {
    let r = Ref {
        file: String::new(),
        line: 1,
        raw: "use".into(),
    };
    b.edge(from, to, r).expect("add graph edge");
}

fn build_fan_in_graph(
    root: &Path,
    extra_nodes: &[&str],
    caller_prefix: &str,
    targets: &[&str],
) -> Graph {
    let mut b = GraphBuilder::new();
    for p in extra_nodes {
        b.ensure_path(p, Some("rust"));
    }
    let callers: Vec<NodeId> = (0..4)
        .map(|i| b.ensure_path(&format!("{caller_prefix}/caller_{i}.rs"), Some("rust")))
        .collect();
    for p in targets {
        let target = b.ensure_path(p, Some("rust"));
        for &caller in &callers {
            add_edge(&mut b, caller, target);
        }
    }
    b.build(root.to_string_lossy().into_owned())
}

fn crates_config(exclude_tests: bool) -> Config {
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["crates".into()];
    if exclude_tests {
        cfg.project.exclude = vec!["**/tests/**".into()];
    }
    cfg
}

fn assess_testability(root: &Path, cfg: &Config, graph: &Graph) -> GoalAssessment {
    let mut cfg = cfg.clone();
    cfg.architecture.goals = vec![ArchitectureGoal {
        name: "Testability".into(),
        attribute: Some(Attr::Maintainability),
        sub_attribute: Some(Sub::Testability),
        ..ArchitectureGoal::default()
    }];
    let mut out = quality_goal_assessment(root, &cfg, graph, &[], None);
    assert_eq!(out.len(), 1);
    out.remove(0)
}

fn kpi_val(a: &GoalAssessment, name: &str) -> Option<f64> {
    a.kpis.iter().find(|k| k.name == name).map(|k| k.value)
}

fn assert_linear(label: &str, max_ratio: f64, small: impl FnMut(), large: impl FnMut()) {
    let (t_small, t_large) = fastest_pair(3, small, large);
    assert!(t_small >= MIN_SMALL_SECS, "{label} small={t_small}s");
    let ratio = t_large / t_small;
    assert!(
        ratio < max_ratio,
        "{label} ratio={ratio:.2} >= {max_ratio} (small={t_small:.4}s, large={t_large:.4}s)"
    );
}

#[cfg(unix)]
fn seed_adversarial_symlinks(repo_root: &Path) -> tempfile::TempDir {
    let outside = tempfile::tempdir().expect("outside tempdir");
    write_file(outside.path(), "escaped_file.rs", "#[test]\nfn nope() {}\n");
    write_file(
        outside.path(),
        "escaped_dir/escaped_nested.rs",
        "#[test]\nfn nope() {}\n",
    );
    write_file(
        outside.path(),
        "escaped_lib.rs",
        "#[cfg(test)]\nmod should_stay_prod;\n",
    );
    let tests_dir = repo_root.join("crates/demo/tests");
    std::os::unix::fs::symlink(
        outside.path().join("escaped_file.rs"),
        tests_dir.join("escaped_file.rs"),
    )
    .expect("symlink file");
    std::os::unix::fs::symlink(
        outside.path().join("escaped_dir"),
        tests_dir.join("escaped_dir"),
    )
    .expect("symlink dir");
    std::os::unix::fs::symlink(
        "/nonexistent/svelo/dangling.rs",
        tests_dir.join("dangling.rs"),
    )
    .expect("dangling symlink");
    std::os::unix::fs::symlink(&tests_dir, tests_dir.join("cycle_dir")).expect("cyclic symlink");
    std::os::unix::fs::symlink(
        outside.path().join("escaped_lib.rs"),
        repo_root.join("crates/demo/src/lib.rs"),
    )
    .expect("symlink lib.rs");
    outside
}

fn seed_disk_and_cfg_scaling(root: &Path, count: usize, pad_lines: usize) -> (Config, Graph) {
    let mut b = GraphBuilder::new();
    let mut lib_src = "// padding comment line for linear testability scaling\n".repeat(pad_lines);
    for i in 0..count {
        lib_src.push_str(&format!("#[cfg(test)]\nmod helper_{i:03}_check;\n"));
        write_file(
            root,
            &format!("crates/demo/src/helper_{i:03}_check.rs"),
            "#[test]\nfn h() {}\n",
        );
        write_file(
            root,
            &format!("crates/demo/tests/mod_{i:03}.rs"),
            "#[test]\nfn t() {}\n",
        );
        let prod = b.ensure_path(&format!("demo/src/mod_{i:03}.rs"), Some("rust"));
        let helper = b.ensure_path(&format!("demo/src/helper_{i:03}_check.rs"), Some("rust"));
        for c in 0..4 {
            let caller = b.ensure_path(&format!("demo/src/c_{i:03}_{c}.rs"), Some("rust"));
            add_edge(&mut b, caller, prod);
            add_edge(&mut b, caller, helper);
        }
    }
    write_file(root, "crates/demo/src/lib.rs", &lib_src);
    b.ensure_path("demo/src/lib.rs", Some("rust"));
    (
        crates_config(true),
        b.build(root.to_string_lossy().into_owned()),
    )
}

fn seed_cfg_test_parents(root: &Path) -> [&'static str; 4] {
    let parents = [
        (
            "demo/src/lib.rs",
            "pub mod service;\npub mod sub;\npub mod incremental_check;\n#[cfg(test)]\nmod test_graphs;\n#[cfg(test)]\npub(crate) mod foo_check;\n// #[cfg(test)]\npub mod commented_out_prod;\n",
        ),
        (
            "demo/src/main.rs",
            "#[cfg(test)]\nmod app_check;\nfn main() {}\n",
        ),
        (
            "demo/src/service.rs",
            "pub fn run() {}\n#[cfg(test)]\nmod view_check;\n",
        ),
        (
            "demo/src/sub/mod.rs",
            "pub fn entry() {}\n#[cfg(test)]\nmod sub_check;\n",
        ),
    ];
    for (p, src) in parents {
        write_file(root, &format!("crates/{p}"), src);
    }
    parents.map(|(p, _)| p)
}

#[test]
fn out_of_line_cfg_test_modules_are_excluded_from_production_modules() {
    let dir = tempfile::tempdir().expect("tempdir");
    let parents = seed_cfg_test_parents(dir.path());
    let targets = [
        "demo/src/test_graphs.rs",
        "demo/src/foo_check.rs",
        "demo/src/app_check.rs",
        "demo/src/service/view_check.rs",
        "demo/src/sub/sub_check.rs",
        "demo/src/incremental_check.rs",
        "demo/src/commented_out_prod.rs",
    ];
    for t in targets {
        write_file(dir.path(), &format!("crates/{t}"), "pub fn item() {}\n");
    }
    let graph = build_fan_in_graph(dir.path(), &parents, "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(false), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(10.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(2.0),
        "{:?}",
        out.findings
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    assert_eq!(
        actual,
        BTreeSet::from([
            "testability-untested-module:demo/src/commented_out_prod.rs",
            "testability-untested-module:demo/src/incremental_check.rs",
        ]),
        "{:?}",
        out.findings
    );
}

#[test]
fn disk_tests_dir_covers_crate_modules_when_excluded_from_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    for rel in [
        "crates/svelo-engine/tests/test_coverage.rs",
        "crates/svelo-engine/tests/test_evidence_tests.rs",
        "crates/svelo-engine/tests/nested_mod.rs",
    ] {
        write_file(dir.path(), rel, "#[test]\nfn covers() {}\n");
    }
    let targets = [
        "svelo-engine/src/test_coverage.rs",
        "svelo-engine/src/test_evidence.rs",
        "svelo-engine/src/sub/nested_mod.rs",
        "svelo-engine/src/untested_mod.rs",
        "other-crate/src/test_coverage.rs",
    ];
    let graph = build_fan_in_graph(dir.path(), &[], "svelo-engine/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(9.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(3.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(2.0),
        "{:?}",
        out.findings
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:other-crate/src/test_coverage.rs",
        "testability-untested-module:svelo-engine/src/untested_mod.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

#[test]
fn disk_tests_walk_ignores_escaping_dangling_and_cyclic_symlinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "crates/demo/tests/legit.rs",
        "#[test]\nfn ok() {}\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/should_stay_prod.rs",
        "pub fn x() {}\n",
    );
    #[cfg(unix)]
    let _outside = seed_adversarial_symlinks(dir.path());

    let targets = [
        "demo/src/legit.rs",
        "demo/src/escaped_file.rs",
        "demo/src/escaped_nested.rs",
        "demo/src/dangling.rs",
        "demo/src/should_stay_prod.rs",
    ];
    let graph = build_fan_in_graph(dir.path(), &["demo/src/lib.rs"], "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(1.0),
        "{:?}",
        out.kpis
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:demo/src/dangling.rs",
        "testability-untested-module:demo/src/escaped_file.rs",
        "testability-untested-module:demo/src/escaped_nested.rs",
        "testability-untested-module:demo/src/should_stay_prod.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

#[test]
fn disk_tests_and_cfg_test_mod_scan_scale_linearly() {
    let (ds, dl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (cs, gs) = seed_disk_and_cfg_scaling(ds.path(), 20, 2);
    let (cl, gl) = seed_disk_and_cfg_scaling(dl.path(), 60, 2);
    let check_n = assess_testability(ds.path(), &cs, &gs);
    assert_eq!(
        kpi_val(&check_n, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        check_n.findings
    );
    assert_linear(
        "DiskTestsCount",
        6.5,
        || {
            for _ in 0..25 {
                std::hint::black_box(assess_testability(ds.path(), &cs, &gs).kpis.len());
            }
        },
        || {
            for _ in 0..25 {
                std::hint::black_box(assess_testability(dl.path(), &cl, &gl).kpis.len());
            }
        },
    );
    let (ls, ll) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (lcs, lgs) = seed_disk_and_cfg_scaling(ls.path(), 2, 3_000);
    let (lcl, lgl) = seed_disk_and_cfg_scaling(ll.path(), 2, 6_000);
    let check_l = assess_testability(ls.path(), &lcs, &lgs);
    assert_eq!(
        kpi_val(&check_l, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        check_l.findings
    );
    assert_linear(
        "CfgTestModLength",
        3.5,
        || {
            for _ in 0..40 {
                std::hint::black_box(assess_testability(ls.path(), &lcs, &lgs).kpis.len());
            }
        },
        || {
            for _ in 0..40 {
                std::hint::black_box(assess_testability(ll.path(), &lcl, &lgl).kpis.len());
            }
        },
    );
}

#[test]
fn cfg_test_scanner_handles_multibyte_and_invalid_utf8_in_block_comments() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "crates/demo/src/utf8_comment.rs",
        "/* café\n   日本語\n*/\n#[cfg(test)]\nmod utf8_helper;\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/utf8_comment/utf8_helper.rs",
        "pub fn help() {}\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/nested_emoji.rs",
        "pub fn work() {} /* /* 🚀\n*/\n*/\n#[cfg(test)]\nfn t() {}\n",
    );
    let invalid_path = dir.path().join("crates/demo/src/invalid_utf8_comment.rs");
    fs::write(&invalid_path, b"/* \xff\xfe\n*/\n#[cfg(test)]\nfn t() {}\n")
        .expect("write invalid utf8 fixture");

    let targets = [
        "demo/src/utf8_comment.rs",
        "demo/src/utf8_comment/utf8_helper.rs",
        "demo/src/nested_emoji.rs",
        "demo/src/invalid_utf8_comment.rs",
    ];
    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(false), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(7.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(3.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        out.findings
    );
}

#[test]
fn disk_tests_walk_handles_wide_sibling_subdir_tree() {
    #[cfg(unix)]
    if std::env::var_os("SVELO_WIDE_TREE_CHILD").is_none() {
        let exe = std::env::current_exe().expect("current test binary");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(r#"ulimit -Sn 256 2>/dev/null || true; exec "$@""#)
            .arg("sh")
            .arg(exe)
            .arg("disk_tests_walk_handles_wide_sibling_subdir_tree")
            .arg("--test-threads=1")
            .env("SVELO_WIDE_TREE_CHILD", "1")
            .output()
            .expect("run wide-tree test under RLIMIT_NOFILE=256");
        assert!(
            out.status.success(),
            "wide-tree test failed under RLIMIT_NOFILE=256:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }

    const SIBLING_DIRS: usize = 320;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut target_names = Vec::with_capacity(SIBLING_DIRS + 1);
    for i in 0..SIBLING_DIRS {
        write_file(
            dir.path(),
            &format!("crates/demo/tests/sub_{i:03}/mod_{i:03}.rs"),
            "#[test]\nfn t() {}\n",
        );
        target_names.push(format!("demo/src/mod_{i:03}.rs"));
    }
    write_file(
        dir.path(),
        "crates/demo/tests/sub_000/nested/deep_mod.rs",
        "#[test]\nfn deep() {}\n",
    );
    target_names.push("demo/src/deep_mod.rs".to_string());

    let target_refs: Vec<&str> = target_names.iter().map(String::as_str).collect();
    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &target_refs);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some((SIBLING_DIRS + 1) as f64),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        out.findings
    );
}
