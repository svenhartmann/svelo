//! Shared multi-language parity matrix for fast-path checks (`preflight`,
//! `check --changed`) against `full check` across `modules.depth = 0` and file depth.

use std::fs;
use std::path::{Path, PathBuf};

use svelo_engine::core::{Finding, FindingKind, PreflightReport, PreflightRiskLevel};
use svelo_engine::{
    IncrementalCheckOptions, IncrementalCheckResult, IncrementalStatus, Level, LoadedConfig,
    PreflightRequest, analyze_run_quiet, build_preflight, check_changed_files, load_config,
};

/// One language scenario with a clean baseline and a single-file edit introducing
/// a forbidden `ui -> db` layer dependency.
pub struct ParityCase {
    pub id: &'static str,
    pub lang: &'static str,
    pub source_roots: &'static [&'static str],
    pub ui_globs: &'static [&'static str],
    pub db_globs: &'static [&'static str],
    pub base_files: &'static [(&'static str, &'static str)],
    pub edited_file: &'static str,
    pub violating_content: &'static str,
    pub db_target: &'static str,
    pub clean_target: &'static str,
    pub pair_depth0: &'static str,
    pub pair_file_depth: &'static str,
    /// Known gap in `incremental_patch`: if `Some(spec)`, `check --changed`
    /// currently emits an `incomplete_resolution` diagnostic for `spec` instead
    /// of resolving the cross-layer import (e.g. Go `go.mod` module prefix).
    pub incremental_unresolved_gap: Option<&'static str>,
}

impl ParityCase {
    pub fn expected_pair(&self, depth: u8) -> &'static str {
        if depth == 0 {
            self.pair_depth0
        } else {
            self.pair_file_depth
        }
    }
}

pub fn parity_cases() -> Vec<ParityCase> {
    vec![
        ts_case(),
        rust_mod_path_case(),
        go_pkg_star_case(),
        java_star_case(),
        swift_subdir_case(),
        csharp_multi_ns_case(),
        php_multi_ns_case(),
    ]
}

fn ts_case() -> ParityCase {
    ParityCase {
        id: "ts",
        lang: "ts",
        source_roots: &["src"],
        ui_globs: &["ui", "ui/**"],
        db_globs: &["db", "db/**"],
        base_files: &[
            ("src/ui/s.ts", "export const s = () => 1;\n"),
            ("src/db/t.ts", "export const t = () => 2;\n"),
            ("src/other/c.ts", "export const c = () => 3;\n"),
        ],
        edited_file: "src/ui/s.ts",
        violating_content: "import { t } from '../db/t';\nexport const s = () => t();\n",
        db_target: "src/db/t.ts",
        clean_target: "src/other/c.ts",
        pair_depth0: "ui -> db",
        pair_file_depth: "ui/s.ts -> db/t.ts",
        incremental_unresolved_gap: None,
    }
}

fn rust_mod_path_case() -> ParityCase {
    ParityCase {
        id: "rust_mod_path",
        lang: "rs",
        source_roots: &["src"],
        ui_globs: &["ui", "ui/**"],
        db_globs: &["db", "db/**"],
        base_files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            ("src/lib.rs", "pub mod ui;\npub mod db;\npub mod other;\n"),
            ("src/ui/mod.rs", "pub mod s;\n"),
            ("src/ui/s.rs", "pub fn s() -> u32 { 1 }\n"),
            ("src/db/mod.rs", "pub mod t;\n"),
            ("src/db/t.rs", "pub fn t() -> u32 { 2 }\n"),
            ("src/other/mod.rs", "pub mod c;\n"),
            ("src/other/c.rs", "pub fn c() -> u32 { 3 }\n"),
        ],
        edited_file: "src/ui/s.rs",
        violating_content: "#[path = \"../db/t.rs\"]\nmod db_t;\npub fn s() -> u32 { db_t::t() }\n",
        db_target: "src/db/t.rs",
        clean_target: "src/other/c.rs",
        pair_depth0: "ui -> db",
        pair_file_depth: "ui/s.rs -> db/t.rs",
        incremental_unresolved_gap: None,
    }
}

fn go_pkg_star_case() -> ParityCase {
    ParityCase {
        id: "go_pkg_star",
        lang: "go",
        source_roots: &["src"],
        ui_globs: &["ui", "ui/**"],
        db_globs: &["db", "db/**"],
        base_files: &[
            ("go.mod", "module example.org/app\n"),
            ("src/ui/s.go", "package ui\nvar S = 1\n"),
            ("src/db/t.go", "package db\nvar T = 1\n"),
            ("src/db/sub/u.go", "package sub\nvar U = 1\n"),
            ("src/api/a.go", "package api\nvar A = 1\n"),
        ],
        edited_file: "src/ui/s.go",
        violating_content: "package ui\nimport \"example.org/app/src/db\"\nvar S = db.T\n",
        db_target: "src/db/t.go",
        clean_target: "src/db/sub/u.go",
        pair_depth0: "ui -> db",
        pair_file_depth: "ui/s.go -> db/*",
        // Known gap: `incremental_patch` does not yet consult `go.mod` module paths.
        incremental_unresolved_gap: Some("example.org/app/src/db"),
    }
}

fn java_star_case() -> ParityCase {
    ParityCase {
        id: "java_star",
        lang: "java",
        source_roots: &["src"],
        ui_globs: &["app", "app/ui/**"],
        db_globs: &["lib", "lib/db/**"],
        base_files: &[
            ("src/S.java", "package app.ui;\nclass S {}\n"),
            ("src/T.java", "package lib.db;\npublic class T {}\n"),
            ("src/U.java", "package lib.db;\npublic class U {}\n"),
            (
                "src/Other.java",
                "package other.api;\npublic class Other {}\n",
            ),
        ],
        edited_file: "src/S.java",
        violating_content: "package app.ui;\nimport lib.db.*;\nclass S {}\n",
        db_target: "src/T.java",
        clean_target: "src/Other.java",
        pair_depth0: "app -> lib",
        pair_file_depth: "app/ui/S.java -> lib/db/*",
        incremental_unresolved_gap: None,
    }
}

fn swift_subdir_case() -> ParityCase {
    ParityCase {
        id: "swift_subdir",
        lang: "swift",
        source_roots: &["Sources"],
        ui_globs: &["Ui", "Ui/**"],
        db_globs: &["Core", "Core/**"],
        base_files: &[
            (
                "Package.swift",
                "let p = Package(name: \"app\", targets: [.target(name: \"Ui\"), .target(name: \"Core\"), .target(name: \"Api\")])\n",
            ),
            ("Sources/Ui/S.swift", "struct S {}\n"),
            ("Sources/Core/Model/A.swift", "struct A {}\n"),
            ("Sources/Api/Model/B.swift", "struct B {}\n"),
        ],
        edited_file: "Sources/Ui/S.swift",
        violating_content: "import Core\nstruct S {}\n",
        db_target: "Sources/Core/Model/A.swift",
        clean_target: "Sources/Api/Model/B.swift",
        pair_depth0: "Ui -> Core",
        pair_file_depth: "Ui/S.swift -> Core/*",
        incremental_unresolved_gap: None,
    }
}

fn csharp_multi_ns_case() -> ParityCase {
    ParityCase {
        id: "cs_multi_ns",
        lang: "cs",
        source_roots: &["src"],
        ui_globs: &["Ui", "Ui/**"],
        db_globs: &["App", "App/**"],
        base_files: &[
            ("src/S.cs", "namespace Ui;\nclass S {}\n"),
            (
                "src/x.cs",
                "namespace App.First\n{\n}\nnamespace App.Second\n{\n    class T {}\n}\n",
            ),
            ("src/c.cs", "namespace Other;\nclass C {}\n"),
        ],
        edited_file: "src/S.cs",
        violating_content: "namespace Ui;\nusing App.Second;\nclass S {}\n",
        db_target: "src/x.cs",
        clean_target: "src/c.cs",
        pair_depth0: "Ui -> App",
        pair_file_depth: "Ui/S.cs -> App/Second/*",
        incremental_unresolved_gap: None,
    }
}

fn php_multi_ns_case() -> ParityCase {
    ParityCase {
        id: "php_multi_ns",
        lang: "php",
        source_roots: &["src"],
        ui_globs: &["Ui", "Ui/**"],
        db_globs: &["App", "App/**"],
        base_files: &[
            ("src/S.php", "<?php\nnamespace Ui;\nclass S {}\n"),
            (
                "src/x.php",
                "<?php\nnamespace App\\First {\n}\nnamespace App\\Second {\n    class T {}\n}\n",
            ),
            ("src/c.php", "<?php\nnamespace Other;\nclass C {}\n"),
        ],
        edited_file: "src/S.php",
        violating_content: "<?php\nnamespace Ui;\nuse App\\Second\\T;\nclass S {}\n",
        db_target: "src/x.php",
        clean_target: "src/c.php",
        pair_depth0: "Ui -> App",
        pair_file_depth: "Ui/S.php -> App/Second/*",
        incremental_unresolved_gap: None,
    }
}

pub fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, content).expect("write");
}

fn toml_list(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Materialize `case` into `root` at `depth` in its clean baseline state.
pub fn setup_clean_project(root: &Path, case: &ParityCase, depth: u8) -> LoadedConfig {
    let toml = format!(
        "derive_layers = false\n[project]\nsource_roots = [{}]\nlanguages = [\"{}\"]\n[modules]\ndepth = {depth}\n[[layers]]\nname = \"ui\"\ncontains = [{}]\nmay_depend_on = []\n[[layers]]\nname = \"db\"\ncontains = [{}]\nmay_depend_on = []\n",
        toml_list(case.source_roots),
        case.lang,
        toml_list(case.ui_globs),
        toml_list(case.db_globs),
    );
    write_file(root, "svelo.toml", &toml);
    for (rel, content) in case.base_files {
        write_file(root, rel, content);
    }
    load_config(None, root).expect("parity fixture svelo.toml must parse")
}

pub fn run_full_check_layers(root: &Path, loaded: &LoadedConfig) -> Vec<Finding> {
    let run = analyze_run_quiet(root, loaded, Level::Module).expect("full check");
    run.report
        .findings
        .into_iter()
        .filter(|f| f.kind == FindingKind::LayerViolation)
        .collect()
}

pub fn run_preflight_target(
    root: &Path,
    loaded: &LoadedConfig,
    target: &str,
) -> (PreflightReport, Vec<String>) {
    let req = PreflightRequest {
        targets: vec![target.into()],
        base: None,
        staged: false,
    };
    let report = build_preflight(root, &loaded.config, &req).expect("preflight");
    let hits = report
        .layers_and_rules
        .items
        .iter()
        .filter(|item| item.contains("] layer-"))
        .cloned()
        .collect();
    (report, hits)
}

pub fn run_incremental(
    root: &Path,
    loaded: &LoadedConfig,
    changed: &str,
) -> IncrementalCheckResult {
    let opts = IncrementalCheckOptions {
        budget_ms: None,
        allow_full_fallback: false,
    };
    check_changed_files(root, loaded, &[PathBuf::from(changed)], &opts).expect("incremental check")
}

pub fn assert_preflight_matches_full(case: &ParityCase, depth: u8) {
    let dir = tempfile::tempdir().expect("tempdir");
    let loaded = setup_clean_project(dir.path(), case, depth);
    write_file(dir.path(), case.edited_file, case.violating_content);

    let full_layers = run_full_check_layers(dir.path(), &loaded);
    assert_eq!(
        full_layers.len(),
        1,
        "{} depth={depth}: expected 1 full-check layer violation, got {full_layers:?}",
        case.id
    );
    let expected = format!("[error] layer-1: {}", case.expected_pair(depth));

    for target in [case.edited_file, case.db_target] {
        let (report, hits) = run_preflight_target(dir.path(), &loaded, target);
        assert_eq!(
            hits.as_slice(),
            std::slice::from_ref(&expected),
            "{} depth={depth} target={target}",
            case.id
        );
        assert!(
            report.risk_level >= PreflightRiskLevel::High,
            "{} depth={depth} target={target}: {:?}",
            case.id,
            report.risk_level
        );
    }

    let (clean_report, clean_hits) = run_preflight_target(dir.path(), &loaded, case.clean_target);
    assert!(
        clean_hits.is_empty(),
        "{} depth={depth} clean={} leaked hits: {clean_hits:?}",
        case.id,
        case.clean_target
    );
    assert!(clean_report.risk_level < PreflightRiskLevel::High);
}

pub fn assert_incremental_matches_full(case: &ParityCase, depth: u8) {
    let dir = tempfile::tempdir().expect("tempdir");
    let loaded = setup_clean_project(dir.path(), case, depth);

    // Warm cache on the clean baseline.
    let base_layers = run_full_check_layers(dir.path(), &loaded);
    assert!(
        base_layers.is_empty(),
        "{} depth={depth}: clean base had violations {base_layers:?}",
        case.id
    );

    // Introduce the violating import and compare `check --changed` to `full check`.
    write_file(dir.path(), case.edited_file, case.violating_content);
    let inc = run_incremental(dir.path(), &loaded, case.edited_file);
    let full = run_full_check_layers(dir.path(), &loaded);
    assert_eq!(full.len(), 1, "{} depth={depth}: full={full:?}", case.id);
    if let Some(gap_spec) = case.incremental_unresolved_gap {
        assert!(
            inc.diagnostics
                .iter()
                .any(|d| d.kind == "incomplete_resolution" && d.message.contains(gap_spec)),
            "{} depth={depth}: expected incomplete_resolution gap for `{gap_spec}`, got {inc:?}",
            case.id
        );
        return;
    }
    assert_eq!(
        inc.status,
        IncrementalStatus::Fail,
        "{} depth={depth}: incremental missed violation; inc={inc:?} full={full:?}",
        case.id
    );
    let inc_layers: Vec<_> = inc
        .new_findings
        .iter()
        .filter(|f| f.kind == FindingKind::LayerViolation)
        .collect();
    assert_eq!(
        inc_layers.len(),
        full.len(),
        "{} depth={depth}: inc={inc_layers:?} vs full={full:?}",
        case.id
    );
    assert_incremental_revert(dir.path(), &loaded, case, depth);
}

fn assert_incremental_revert(root: &Path, loaded: &LoadedConfig, case: &ParityCase, depth: u8) {
    let base_content = case
        .base_files
        .iter()
        .find(|(rel, _)| *rel == case.edited_file)
        .expect("edited_file must be in base_files")
        .1;
    write_file(root, case.edited_file, base_content);
    let resolved = run_incremental(root, loaded, case.edited_file);
    assert_eq!(
        resolved.status,
        IncrementalStatus::Pass,
        "{} depth={depth}: revert did not pass: {resolved:?}",
        case.id
    );
    assert!(
        resolved
            .resolved_findings
            .iter()
            .any(|f| f.kind == FindingKind::LayerViolation),
        "{} depth={depth}: revert did not resolve layer violation: {resolved:?}",
        case.id
    );
}
