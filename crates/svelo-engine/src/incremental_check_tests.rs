//! Tests for fast incremental single-file checks (ADR 0031 T06).

use std::fs;
use std::path::{Path, PathBuf};

use svelo_core::{
    Config, ConfigSource, DependencyRule, FindingKind, LayerConfig, LayerOrigin, Severity,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest, fastest_pair};

use crate::cache;
use crate::config::{LoadedConfig, load_config};
use crate::effective::{analyze_run_quiet, effective_run};
use crate::incremental_check::{IncrementalCheckOptions, IncrementalStatus, check_changed_files};
use crate::pipeline::Level;

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, content) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }
}

fn ts_loaded(root: &Path, cfg: Config) -> LoadedConfig {
    let mut loaded = load_config(None, root).expect("load_config");
    loaded.config = cfg;
    loaded
        .sources
        .insert("project".into(), ConfigSource::Declared);
    loaded
        .sources
        .insert("modules".into(), ConfigSource::Declared);
    loaded
}

fn rules_fixture() -> (tempfile::TempDir, LoadedConfig) {
    let dir = tempfile::tempdir().expect("tempdir");
    write_files(
        dir.path(),
        &[
            (
                "src/a/a.ts",
                "import { b } from '../b/b';\nexport const a = b;\n",
            ),
            ("src/b/b.ts", "export const b = 1;\n"),
            ("src/domain/d.ts", "export const d = 1;\n"),
            ("src/ui/u.ts", "export const u = 1;\n"),
            ("src/infra/i.ts", "export const i = 1;\n"),
        ],
    );
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["src".into()];
    cfg.project.languages = vec!["ts".into()];
    cfg.modules.depth = 0;
    cfg.derive_layers = false;
    cfg.layers = vec![
        LayerConfig {
            name: "domain".into(),
            contains: vec!["domain".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "ui".into(),
            contains: vec!["ui".into()],
            may_depend_on: vec!["domain".into()],
            origin: LayerOrigin::Declared,
        },
    ];
    cfg.dependency_rules = vec![DependencyRule {
        name: "no-domain-infra".into(),
        from: vec!["domain/**".into()],
        to: vec!["infra/**".into()],
        severity: Severity::Error,
        message: "domain must not depend on infra".into(),
    }];
    let mut loaded = ts_loaded(dir.path(), cfg);
    loaded
        .sources
        .insert("layers".into(), ConfigSource::Declared);
    let clean = analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("warm scan");
    assert!(clean.report.findings.is_empty());
    (dir, loaded)
}

#[test]
fn incremental_detects_new_cycle_layer_and_dependency_rule_violations() {
    let (dir, loaded) = rules_fixture();
    let opts = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };

    fs::write(
        dir.path().join("src/b/b.ts"),
        "import { a } from '../a/a';\nexport const b = a;\n",
    )
    .unwrap();
    assert!(cache::load_for_incremental(dir.path()).is_some());
    let cycle_res =
        check_changed_files(dir.path(), &loaded, &[PathBuf::from("src/b/b.ts")], &opts).unwrap();
    assert_eq!(cycle_res.status, IncrementalStatus::Fail);
    assert_eq!(cycle_res.scope, "incremental_imports_only");
    assert_eq!(cycle_res.semantic_status, "skipped_fast_hook");
    assert!(
        cycle_res
            .new_findings
            .iter()
            .any(|f| f.kind == FindingKind::Cycle)
    );
    let full = effective_run(dir.path(), &loaded, Level::Module).unwrap();
    assert!(
        full.report
            .findings
            .iter()
            .any(|f| f.kind == FindingKind::Cycle)
    );

    fs::write(dir.path().join("src/b/b.ts"), "export const b = 1;\n").unwrap();
    fs::write(
        dir.path().join("src/domain/d.ts"),
        "import { u } from '../ui/u';\nimport { i } from '../infra/i';\nexport const d = u + i;\n",
    )
    .unwrap();
    let rule_res = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("src/domain/d.ts")],
        &opts,
    )
    .unwrap();
    assert_eq!(rule_res.status, IncrementalStatus::Fail);
    assert!(
        rule_res
            .new_findings
            .iter()
            .any(|f| f.kind == FindingKind::LayerViolation)
    );
    assert!(
        rule_res
            .new_findings
            .iter()
            .any(|f| f.kind == FindingKind::DependencyRule)
    );
}

fn cyclic_fixture() -> (tempfile::TempDir, LoadedConfig) {
    let dir = tempfile::tempdir().expect("tempdir");
    write_files(
        dir.path(),
        &[
            (
                "src/a/a.ts",
                "import { b } from '../b/b';\nexport const a = b;\n",
            ),
            (
                "src/b/b.ts",
                "import { a } from '../a/a';\nexport const b = a;\n",
            ),
        ],
    );
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["src".into()];
    cfg.project.languages = vec!["ts".into()];
    cfg.modules.depth = 0;
    let loaded = ts_loaded(dir.path(), cfg);
    (dir, loaded)
}

#[test]
fn incremental_cold_cache_fallback_and_resolved_cycle() {
    let (dir, loaded) = cyclic_fixture();
    let no_fb = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };
    let cold =
        check_changed_files(dir.path(), &loaded, &[PathBuf::from("src/b/b.ts")], &no_fb).unwrap();
    assert_eq!(cold.status, IncrementalStatus::ColdCacheSkipped);
    assert!(cold.hint.as_deref().unwrap_or("").contains("svelo scan"));

    let warmed = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("src/b/b.ts")],
        &IncrementalCheckOptions::default(),
    )
    .unwrap();
    assert_eq!(warmed.scope, "full_fallback");
    assert_eq!(warmed.status, IncrementalStatus::Fail);

    fs::write(dir.path().join("src/b/b.ts"), "export const b = 1;\n").unwrap();
    let resolved =
        check_changed_files(dir.path(), &loaded, &[PathBuf::from("src/b/b.ts")], &no_fb).unwrap();
    assert_eq!(resolved.status, IncrementalStatus::Pass);
    assert_eq!(resolved.resolved_findings.len(), 1);
}

#[test]
fn incremental_handles_deleted_file_unresolved_import_and_manifest_edit() {
    let (dir, loaded) = cyclic_fixture();
    analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
    let no_fb = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };

    fs::write(
        dir.path().join("src/b/b.ts"),
        "import { x } from '../missing/ghost';\nexport const b = x;\n",
    )
    .unwrap();
    let diag_res =
        check_changed_files(dir.path(), &loaded, &[PathBuf::from("src/b/b.ts")], &no_fb).unwrap();
    assert!(
        diag_res
            .diagnostics
            .iter()
            .any(|d| d.kind == "incomplete_resolution")
    );

    fs::remove_file(dir.path().join("src/b/b.ts")).unwrap();
    let del_res =
        check_changed_files(dir.path(), &loaded, &[PathBuf::from("src/b/b.ts")], &no_fb).unwrap();
    assert_eq!(del_res.status, IncrementalStatus::Pass);
    assert_eq!(del_res.resolved_findings.len(), 1);

    fs::write(dir.path().join("package.json"), "{}\n").unwrap();
    let man_res = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("package.json")],
        &no_fb,
    )
    .unwrap();
    assert_eq!(man_res.status, IncrementalStatus::ColdCacheSkipped);
    assert!(
        man_res
            .diagnostics
            .iter()
            .any(|d| d.kind == "manifest_change")
    );
}

fn make_chain_repo(count: usize) -> (tempfile::TempDir, LoadedConfig) {
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..count {
        let body = if i + 1 < count {
            format!(
                "import {{ m{} }} from '../m{}/file';\nexport const m{i} = m{};\n",
                i + 1,
                i + 1,
                i + 1
            )
        } else {
            format!("export const m{i} = {i};\n")
        };
        let path = dir.path().join(format!("src/m{i}/file.ts"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["src".into()];
    cfg.project.languages = vec!["ts".into()];
    cfg.modules.depth = 0;
    cfg.derive_layers = false;
    let loaded = ts_loaded(dir.path(), cfg);
    analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("warm cache");
    (dir, loaded)
}

#[test]
fn incremental_check_cpu_scales_cleanly_and_beats_full_scan() {
    let (small_dir, small_cfg) = make_chain_repo(30);
    let (large_dir, large_cfg) = make_chain_repo(120);
    let target = vec![PathBuf::from("src/m0/file.ts")];
    let opts = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };

    let (small_cpu, large_cpu) = fastest_pair(
        3,
        || {
            let res = check_changed_files(small_dir.path(), &small_cfg, &target, &opts).unwrap();
            assert_eq!(res.status, IncrementalStatus::Pass);
        },
        || {
            let res = check_changed_files(large_dir.path(), &large_cfg, &target, &opts).unwrap();
            assert_eq!(res.status, IncrementalStatus::Pass);
        },
    );
    assert!(small_cpu >= MIN_SMALL_SECS, "small_cpu={small_cpu}");
    let ratio = large_cpu / small_cpu;
    assert!(
        ratio < 8.0,
        "4x repo size caused super-linear incremental CPU ratio {ratio:.2}"
    );

    let inc_large = fastest(3, || {
        let _ = check_changed_files(large_dir.path(), &large_cfg, &target, &opts).unwrap();
    });
    let full_large = fastest(3, || {
        let _ = effective_run(large_dir.path(), &large_cfg, Level::Module).unwrap();
    });
    assert!(
        inc_large < full_large,
        "incremental ({inc_large:.4}s) should beat full scan ({full_large:.4}s)"
    );
}

fn layered_depth1_fixture() -> (tempfile::TempDir, LoadedConfig) {
    let dir = tempfile::tempdir().expect("tempdir");
    write_files(
        dir.path(),
        &[
            ("src/domain/a/a.ts", "export const da = 1;\n"),
            ("src/domain/b/b.ts", "export const db = 1;\n"),
            (
                "src/app/x/x.ts",
                "import { u } from '../../ui/u/u';\nexport const ax = u;\n",
            ),
            ("src/ui/u/u.ts", "export const u = 1;\n"),
        ],
    );
    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["src".into()];
    cfg.project.languages = vec!["ts".into()];
    cfg.modules.depth = 1;
    cfg.derive_layers = false;
    cfg.layers = vec![
        LayerConfig {
            name: "domain".into(),
            contains: vec!["domain/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "app".into(),
            contains: vec!["app/**".into()],
            may_depend_on: vec!["domain".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "ui".into(),
            contains: vec!["ui/**".into()],
            may_depend_on: vec!["app".into(), "domain".into()],
            origin: LayerOrigin::Declared,
        },
    ];
    let mut loaded = ts_loaded(dir.path(), cfg);
    loaded
        .sources
        .insert("layers".into(), ConfigSource::Declared);
    analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("warm cache");
    (dir, loaded)
}

#[test]
fn incremental_layer_diff_is_immune_to_renumbering_and_same_layer_pairs() {
    let (dir, loaded) = layered_depth1_fixture();
    let opts = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };

    // Case 1: Prepended layer violation — base has (app/x -> ui/u) as layer-1.
    // Adding (domain/a -> ui/u) sorts before (app -> ui) and would renumber it.
    fs::write(
        dir.path().join("src/domain/a/a.ts"),
        "import { u } from '../../ui/u/u';\nexport const da = u;\n",
    )
    .unwrap();
    let prepended = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("src/domain/a/a.ts")],
        &opts,
    )
    .unwrap();
    assert_eq!(prepended.status, IncrementalStatus::Fail);
    assert_eq!(prepended.new_findings.len(), 1);
    assert_eq!(prepended.new_findings[0].kind, FindingKind::LayerViolation);
    assert_eq!(prepended.new_findings[0].nodes, ["domain/a", "ui/u"]);

    // Case 2: New violating module pair within the SAME layer pair (domain -> ui).
    analyze_run_quiet(dir.path(), &loaded, Level::Module).expect("rewarm cache");
    fs::write(
        dir.path().join("src/domain/b/b.ts"),
        "import { u } from '../../ui/u/u';\nexport const db = u;\n",
    )
    .unwrap();
    let same_pair = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("src/domain/b/b.ts")],
        &opts,
    )
    .unwrap();
    assert_eq!(same_pair.status, IncrementalStatus::Fail);
    assert_eq!(same_pair.new_findings.len(), 1);
    assert_eq!(same_pair.new_findings[0].nodes, ["domain/b", "ui/u"]);

    // Case 3: Replacing one violating pair with another in the same file.
    fs::write(
        dir.path().join("src/domain/a/a.ts"),
        "import { ax } from '../../app/x/x';\nexport const da = ax;\n",
    )
    .unwrap();
    let replaced = check_changed_files(
        dir.path(),
        &loaded,
        &[PathBuf::from("src/domain/a/a.ts")],
        &opts,
    )
    .unwrap();
    assert_eq!(replaced.status, IncrementalStatus::Fail);
    assert_eq!(replaced.new_findings.len(), 1);
    assert_eq!(replaced.new_findings[0].nodes, ["domain/a", "app/x"]);
    assert_eq!(replaced.resolved_findings.len(), 1);
    assert_eq!(replaced.resolved_findings[0].nodes, ["domain/a", "ui/u"]);
}
