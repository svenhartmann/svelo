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

// SPEC: R4
#[test]
fn nested_src_tests_dirs_cover_sibling_modules_when_excluded_from_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let covered = [
        "svelo-desktop/src/config_editor/save.rs",
        "svelo-desktop/src/config_editor/edit.rs",
        "svelo-desktop/src/config_editor/catalogue.rs",
        "svelo-desktop/src/config_editor/provenance.rs",
        "svelo-desktop/src/ui/forms/field.rs",
    ];
    let uncovered = [
        "svelo-desktop/src/config_editor/untested.rs",
        "svelo-desktop/src/other_feature/save.rs",
        "other-crate/src/config_editor/save.rs",
    ];
    for rel in covered.iter().chain(uncovered.iter()) {
        write_file(dir.path(), &format!("crates/{rel}"), "pub fn run() {}\n");
    }
    for test_rel in [
        "crates/svelo-desktop/src/config_editor/tests/save.rs",
        "crates/svelo-desktop/src/config_editor/tests/edit_tests.rs",
        "crates/svelo-desktop/src/config_editor/tests/catalogue.rs",
        "crates/svelo-desktop/src/config_editor/tests/provenance.rs",
        "crates/svelo-desktop/src/ui/forms/tests/field.rs",
        "crates/svelo-desktop/src/other_feature/my_tests/save.rs",
    ] {
        write_file(dir.path(), test_rel, "#[test]\nfn covers() {}\n");
    }

    let mut targets = Vec::new();
    targets.extend_from_slice(&covered);
    targets.extend_from_slice(&uncovered);
    let graph = build_fan_in_graph(dir.path(), &[], "svelo-desktop/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(12.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(5.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(3.0),
        "{:?}",
        out.findings
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:other-crate/src/config_editor/save.rs",
        "testability-untested-module:svelo-desktop/src/config_editor/untested.rs",
        "testability-untested-module:svelo-desktop/src/other_feature/save.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

// SPEC: R4
#[test]
fn data_only_rust_modules_and_lib_facade_suppress_untested_finding_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exempt: [(&str, &str); 5] = [
        (
            "demo/src/lib.rs",
            "pub mod types;\npub fn facade_entry() {}\n",
        ),
        (
            "demo/src/reexport/mod.rs",
            "pub mod item;\npub use item::Item;\n",
        ),
        (
            "demo/src/types.rs",
            "// fn commented() {}\n/* fn block_commented() {} */\npub const S: &str = \"fn in_str() {}\";\npub const R: &str = r#\"fn in_raw() {}\"#;\npub struct Ref<'a> { pub text: &'a str }\npub enum Mode { Fast, Safe }\n",
        ),
        (
            "demo/src/fn_pointers.rs",
            "pub type Callback = fn(usize) -> bool;\npub struct Hooks { pub on_tick: Option<fn()>, }\n",
        ),
        (
            "demo/src/trait_sigs.rs",
            "pub trait Store {\n    fn load(&self, id: &str) -> Option<String>;\n    fn query<\n        T: Clone,\n    >(\n        &self,\n        key: &str,\n    ) -> Option<T>\n    where\n        T: Default;\n}\nunsafe extern \"C\" {\n    pub fn ffi_call(x: i32) -> i32;\n}\n",
        ),
    ];
    let flagged: [(&str, &str); 6] = [
        (
            "demo/src/logic.rs",
            "pub fn compute(x: u32) -> u32 { x + 1 }\n",
        ),
        (
            "demo/src/async_logic.rs",
            "pub async fn fetch() -> usize { 42 }\n",
        ),
        (
            "demo/src/trait_default.rs",
            "pub trait HasDefault {\n    fn default_impl(&self) -> usize { 1 }\n}\n",
        ),
        (
            "demo/src/multiline_fn.rs",
            "pub fn wrap_sig(\n    a: usize,\n    b: usize,\n) -> usize\nwhere\n    usize: Copy,\n{\n    a + b\n}\n",
        ),
        (
            "demo/src/impl_mod/mod.rs",
            "pub struct Runner;\nimpl Runner {\n    pub fn exec(&self) {}\n}\n",
        ),
        (
            "demo/src/cfg_prod_only.rs",
            "#[cfg(not(test))]\npub fn prod_only() {}\n",
        ),
    ];

    let mut targets = Vec::new();
    for (rel, src) in exempt.iter().chain(flagged.iter()) {
        write_file(dir.path(), &format!("crates/{rel}"), src);
        targets.push(*rel);
    }

    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(false), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(15.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(0.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(6.0),
        "{:?}",
        out.findings
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:demo/src/async_logic.rs",
        "testability-untested-module:demo/src/cfg_prod_only.rs",
        "testability-untested-module:demo/src/impl_mod/mod.rs",
        "testability-untested-module:demo/src/logic.rs",
        "testability-untested-module:demo/src/multiline_fn.rs",
        "testability-untested-module:demo/src/trait_default.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

// SPEC: R4
#[test]
fn fn_detector_handles_multibyte_utf8_char_literals_and_lifetimes() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "crates/demo/src/utf8_data.rs",
        "// prüfe ä € 🦀\n/* fn fake() {} ä € 🦀\n*/\npub const EURO: char = '€';\npub const CRAB: char = '🦀';\npub const MSG: &str = \"ä€🦀 \\\"fn fake() {}\\\" 🦀\";\npub struct Borrowed<'a> { pub s: &'a str }\n",
    );
    let invalid_path = dir.path().join("crates/demo/src/invalid_utf8_data.rs");
    fs::write(
        &invalid_path,
        b"/* \xff\xfe fn fake() {}\n*/\npub struct Raw;\n",
    )
    .expect("write invalid utf8 fixture");
    write_file(
        dir.path(),
        "crates/demo/src/utf8_logic.rs",
        "// 🦀 € ä\npub fn greet() -> &'static str { \"ä€🦀\" }\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/char_quote_logic.rs",
        "pub const QUOTE: char = '\"';\npub fn after_quote() -> char { QUOTE }\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/lifetime_logic.rs",
        "pub fn borrow<'a>(s: &'a str) -> &'a str { s }\n",
    );

    let targets = [
        "demo/src/utf8_data.rs",
        "demo/src/invalid_utf8_data.rs",
        "demo/src/utf8_logic.rs",
        "demo/src/char_quote_logic.rs",
        "demo/src/lifetime_logic.rs",
    ];
    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(false), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.production_modules"),
        Some(9.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(0.0),
        "{:?}",
        out.kpis
    );
    assert_eq!(
        kpi_val(&out, "testability_signals.untested_high_fan_in"),
        Some(3.0),
        "{:?}",
        out.findings
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:demo/src/char_quote_logic.rs",
        "testability-untested-module:demo/src/lifetime_logic.rs",
        "testability-untested-module:demo/src/utf8_logic.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

#[cfg(unix)]
fn seed_nested_adversarial_symlinks(repo_root: &Path) -> tempfile::TempDir {
    let outside = tempfile::tempdir().expect("outside tempdir");
    write_file(outside.path(), "escaped_unit.rs", "#[test]\nfn nope() {}\n");
    write_file(
        outside.path(),
        "escaped_dir/escaped_deep.rs",
        "#[test]\nfn nope() {}\n",
    );
    write_file(
        outside.path(),
        "symlinked_tests_dir/escaped_via_dir.rs",
        "#[test]\nfn nope() {}\n",
    );
    write_file(
        outside.path(),
        "symlinked_pkg/tests/escaped_pkg.rs",
        "#[test]\nfn nope() {}\n",
    );

    let nested_tests = repo_root.join("crates/demo/src/feature/tests");
    std::os::unix::fs::symlink(
        outside.path().join("escaped_unit.rs"),
        nested_tests.join("escaped_unit.rs"),
    )
    .expect("symlink unit");
    std::os::unix::fs::symlink(
        outside.path().join("escaped_dir"),
        nested_tests.join("escaped_dir"),
    )
    .expect("symlink dir");
    std::os::unix::fs::symlink(
        "/nonexistent/svelo/nested_dangling.rs",
        nested_tests.join("dangling.rs"),
    )
    .expect("dangling symlink");
    std::os::unix::fs::symlink(&nested_tests, nested_tests.join("self_cycle"))
        .expect("self cyclic symlink");
    std::os::unix::fs::symlink(
        repo_root.join("crates/demo/src/feature"),
        nested_tests.join("parent_cycle"),
    )
    .expect("parent cyclic symlink");
    std::os::unix::fs::symlink(
        outside.path().join("symlinked_tests_dir"),
        repo_root.join("crates/demo/src/sneaky/tests"),
    )
    .expect("symlinked tests dir");
    std::os::unix::fs::symlink(
        outside.path().join("symlinked_pkg"),
        repo_root.join("crates/demo/src/symlink_pkg"),
    )
    .expect("symlinked pkg dir");
    outside
}

// SPEC: R4
#[test]
fn nested_src_tests_walk_ignores_escaping_dangling_and_cyclic_symlinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let targets = [
        "demo/src/feature/legit.rs",
        "demo/src/feature/escaped_unit.rs",
        "demo/src/feature/escaped_deep.rs",
        "demo/src/feature/dangling.rs",
        "demo/src/sneaky/escaped_via_dir.rs",
        "demo/src/symlink_pkg/escaped_pkg.rs",
    ];
    for rel in targets {
        if !rel.contains("symlink_pkg") {
            write_file(dir.path(), &format!("crates/{rel}"), "pub fn run() {}\n");
        }
    }
    write_file(
        dir.path(),
        "crates/demo/src/feature/tests/legit.rs",
        "#[test]\nfn ok() {}\n",
    );
    #[cfg(unix)]
    let _outside = seed_nested_adversarial_symlinks(dir.path());

    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &targets);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(1.0),
        "{:?}",
        out.kpis
    );
    let actual: BTreeSet<&str> = out.findings.iter().map(String::as_str).collect();
    let expected = BTreeSet::from([
        "testability-untested-module:demo/src/feature/dangling.rs",
        "testability-untested-module:demo/src/feature/escaped_deep.rs",
        "testability-untested-module:demo/src/feature/escaped_unit.rs",
        "testability-untested-module:demo/src/sneaky/escaped_via_dir.rs",
        "testability-untested-module:demo/src/symlink_pkg/escaped_pkg.rs",
    ]);
    assert_eq!(actual, expected, "{:?}", out.findings);
}

// SPEC: R4
#[test]
fn nested_src_tests_walk_handles_wide_sibling_subdir_tree_under_fd_limit() {
    #[cfg(unix)]
    if std::env::var_os("SVELO_NESTED_WIDE_TREE_CHILD").is_none() {
        let exe = std::env::current_exe().expect("current test binary");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(r#"ulimit -Sn 256 2>/dev/null || true; exec "$@""#)
            .arg("sh")
            .arg(exe)
            .arg("nested_src_tests_walk_handles_wide_sibling_subdir_tree_under_fd_limit")
            .arg("--test-threads=1")
            .env("SVELO_NESTED_WIDE_TREE_CHILD", "1")
            .output()
            .expect("run nested wide-tree test under RLIMIT_NOFILE=256");
        assert!(
            out.status.success(),
            "nested wide-tree test failed under RLIMIT_NOFILE=256:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }

    const SIBLING_DIRS: usize = 300;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut target_names = Vec::with_capacity(SIBLING_DIRS);
    for i in 0..SIBLING_DIRS {
        write_file(
            dir.path(),
            &format!("crates/demo/src/sub_{i:03}/logic_{i:03}.rs"),
            "pub fn run() {}\n",
        );
        write_file(
            dir.path(),
            &format!("crates/demo/src/sub_{i:03}/tests/logic_{i:03}.rs"),
            "#[test]\nfn t() {}\n",
        );
        target_names.push(format!("demo/src/sub_{i:03}/logic_{i:03}.rs"));
    }

    let target_refs: Vec<&str> = target_names.iter().map(String::as_str).collect();
    let graph = build_fan_in_graph(dir.path(), &[], "demo/src", &target_refs);
    let out = assess_testability(dir.path(), &crates_config(true), &graph);

    assert_eq!(
        kpi_val(&out, "testability_signals.modules_with_tests"),
        Some(SIBLING_DIRS as f64),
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

fn seed_nested_and_data_scaling(root: &Path, count: usize, pad_lines: usize) -> (Config, Graph) {
    let mut b = GraphBuilder::new();
    let mut data_src = String::from("pub trait Spec {\n");
    for i in 0..pad_lines {
        data_src.push_str(&format!(
            "    fn sig_{i:05}(&self) -> fn(usize) -> bool; // ä € 🦀 \"fn fake() {{}}\"\n"
        ));
    }
    data_src.push_str("}\npub struct Borrowed<'a> { pub s: &'a str }\n");
    write_file(root, "crates/demo/src/data_pad.rs", &data_src);
    let data_node = b.ensure_path("demo/src/data_pad.rs", Some("rust"));
    for c in 0..4 {
        let caller = b.ensure_path(&format!("demo/src/pad_c_{c}.rs"), Some("rust"));
        add_edge(&mut b, caller, data_node);
    }

    for i in 0..count {
        let prod_rel = format!("demo/src/pkg_{i:03}/item_{i:03}.rs");
        write_file(root, &format!("crates/{prod_rel}"), "pub fn run() {}\n");
        write_file(
            root,
            &format!("crates/demo/src/pkg_{i:03}/tests/item_{i:03}.rs"),
            "#[test]\nfn t() {}\n",
        );
        let prod = b.ensure_path(&prod_rel, Some("rust"));
        for c in 0..4 {
            let caller = b.ensure_path(&format!("demo/src/c_{i:03}_{c}.rs"), Some("rust"));
            add_edge(&mut b, caller, prod);
        }
    }
    (
        crates_config(true),
        b.build(root.to_string_lossy().into_owned()),
    )
}

// SPEC: R4
#[test]
fn nested_src_tests_and_fn_detector_scale_linearly() {
    let (ds, dl) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (cs, gs) = seed_nested_and_data_scaling(ds.path(), 20, 4);
    let (cl, gl) = seed_nested_and_data_scaling(dl.path(), 60, 4);
    let check_n = assess_testability(ds.path(), &cs, &gs);
    assert_eq!(
        kpi_val(&check_n, "testability_signals.modules_with_tests"),
        Some(20.0),
        "{:?}",
        check_n.kpis
    );
    assert_eq!(
        kpi_val(&check_n, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        check_n.findings
    );
    assert_linear(
        "NestedSrcTestsCount",
        6.5,
        || {
            for _ in 0..20 {
                std::hint::black_box(assess_testability(ds.path(), &cs, &gs).kpis.len());
            }
        },
        || {
            for _ in 0..20 {
                std::hint::black_box(assess_testability(dl.path(), &cl, &gl).kpis.len());
            }
        },
    );

    let (ls, ll) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (lcs, lgs) = seed_nested_and_data_scaling(ls.path(), 2, 2_500);
    let (lcl, lgl) = seed_nested_and_data_scaling(ll.path(), 2, 5_000);
    let check_l = assess_testability(ls.path(), &lcs, &lgs);
    assert_eq!(
        kpi_val(&check_l, "testability_signals.untested_high_fan_in"),
        Some(0.0),
        "{:?}",
        check_l.findings
    );
    assert_linear(
        "DataOnlyFnScanLength",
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
