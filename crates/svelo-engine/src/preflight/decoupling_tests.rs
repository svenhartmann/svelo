//! Red-first architectural guard and `change_context` characterization tests
//! for decoupling `preflight.rs` and `change_context.rs` below the concrete
//! fan-out threshold (`< 12`).
//!
//! Intentionally avoids importing `super::*` or `crate::preflight` so
//! `preflight.rs -> preflight/decoupling_tests.rs` never introduces a file
//! cycle under `deny_cycles = "file"`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use svelo_analysis::{RULE_HIGH_CONCRETE_FAN_OUT, analyze_testability, sdp_violations};
use svelo_core::FindingKind;
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::change_context::{ChangeContextOptions, build_change_context};
use crate::config::load_config;
use crate::effective::analyze_run_quiet;
use crate::pipeline::Level;

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ directory")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn setup_nm_change_context_repo(root: &Path, n_apps: usize, m_leaves: usize) {
    write_file(
        root,
        "svelo.toml",
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n",
    );
    for j in 0..m_leaves {
        write_file(
            root,
            &format!("src/leaf/m_{j}.ts"),
            &format!("export const leaf_{j} = () => {j};\n"),
        );
    }
    for i in 0..n_apps {
        let mut body = String::new();
        for j in 0..m_leaves {
            body.push_str(&format!("import {{ leaf_{j} }} from '../leaf/m_{j}';\n"));
        }
        body.push_str(&format!("export const app_{i} = () => leaf_0() + {i};\n"));
        write_file(root, &format!("src/app/a_{i}.ts"), &body);
    }
}

fn setup_path_len_change_context_repo(root: &Path, segment_len: usize) -> String {
    write_file(
        root,
        "svelo.toml",
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n",
    );
    let seg = "p".repeat(segment_len);
    let rel = format!("src/{seg}/entry.ts");
    write_file(root, &rel, "export const value = 1;\n");
    rel
}

// SPEC: R6
#[test]
fn preflight_and_change_context_are_below_concrete_fan_out_threshold_without_cycles() {
    let root = workspace_root();
    let loaded = load_config(None, &root).expect("workspace .svelo/svelo.toml must parse cleanly");
    let run =
        analyze_run_quiet(&root, &loaded, Level::Module).expect("workspace analysis must succeed");

    let cycles: Vec<&str> = run
        .report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Cycle)
        .map(|f| f.message.as_deref().unwrap_or(f.id.as_str()))
        .collect();
    assert!(
        cycles.is_empty(),
        "deny_cycles = \"file\" must report 0 cycles, found: {cycles:?}"
    );

    let layer_violations: Vec<&str> = run
        .report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::LayerViolation)
        .map(|f| f.message.as_deref().unwrap_or(f.id.as_str()))
        .collect();
    assert!(
        layer_violations.is_empty(),
        "workspace must report 0 layer violations, found: {layer_violations:?}"
    );

    let sdp = sdp_violations(&run.view);
    assert!(
        sdp.is_empty(),
        "workspace module view must report 0 SDP violations, found: {sdp:?}"
    );

    let testability = analyze_testability(&run.graph, &run.report);
    let high_fan_out: BTreeSet<&str> = testability
        .findings
        .iter()
        .filter(|f| f.rule == RULE_HIGH_CONCRETE_FAN_OUT)
        .map(|f| f.node.as_str())
        .collect();

    let flagged: Vec<&str> = [
        "svelo-engine/src/preflight.rs",
        "svelo-engine/src/change_context.rs",
    ]
    .into_iter()
    .filter(|target| high_fan_out.contains(target))
    .collect();
    assert!(
        flagged.is_empty(),
        "modules must drop below concrete fan-out threshold (< 12), still flagged in {RULE_HIGH_CONCRETE_FAN_OUT}: {flagged:?}"
    );

    let graph_files: BTreeSet<&str> = run.graph.nodes.iter().map(|n| n.name.as_str()).collect();
    for expected in [
        "svelo-engine/src/preflight/signals.rs",
        "svelo-engine/src/preflight/risks.rs",
        "svelo-engine/src/change_context_helpers.rs",
    ] {
        assert!(
            graph_files.contains(expected),
            "expected cohesive submodule {expected} to be part of the analyzed Rust graph"
        );
    }
}

// SPEC: R6
#[test]
fn change_context_characterization_preserves_utf8_and_rejects_adversarial_inputs() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "svelo.toml",
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n",
    );
    let utf8_file = "src/café_€_🦀.ts";
    write_file(
        dir.path(),
        utf8_file,
        "import { helper } from './helper';\n// Kommentar: ä € 🦀\nexport const greet = () => helper() + 1;\n",
    );
    write_file(
        dir.path(),
        "src/helper.ts",
        "export const helper = () => 41;\n",
    );
    write_file(
        dir.path(),
        "src/lookalike_helper.ts",
        "export const helper = () => 99;\n",
    );

    let opts = ChangeContextOptions {
        targets: vec![utf8_file.into()],
        depth: 1,
        ..Default::default()
    };
    let first = build_change_context(dir.path(), &opts).unwrap();
    let second = build_change_context(dir.path(), &opts).unwrap();
    assert_eq!(first.revision.len(), 64);
    assert_eq!(first.revision, second.revision);
    assert!(
        first
            .items
            .iter()
            .any(|row| row["kind"] == "seed" && row["file"] == utf8_file)
    );
    assert!(
        first
            .items
            .iter()
            .any(|row| row["kind"] == "dependency" && row["file"] == "src/helper.ts")
    );
    assert!(
        !first
            .items
            .iter()
            .any(|row| row["file"] == "src/lookalike_helper.ts"),
        "unrelated lookalike file must not leak into change_context"
    );

    write_file(
        dir.path(),
        utf8_file,
        "import { helper } from './helper';\n// geändert: ä € 🦀\nexport const greet = () => helper() + 2;\n",
    );
    let updated = build_change_context(dir.path(), &opts).unwrap();
    assert_ne!(
        updated.revision, first.revision,
        "UTF-8 body edits must advance change_context revision"
    );

    let oversized = format!("src/{}.ts", "a".repeat(1025));
    for bad_target in [
        "../outside.ts",
        "/etc/passwd",
        "src/bad\0.ts",
        "",
        oversized.as_str(),
    ] {
        let bad_opts = ChangeContextOptions {
            targets: vec![bad_target.into()],
            ..Default::default()
        };
        assert!(
            build_change_context(dir.path(), &bad_opts).is_err(),
            "must reject invalid target {bad_target:?}"
        );
    }
    assert!(build_change_context(dir.path(), &ChangeContextOptions::default()).is_err());
    assert!(
        build_change_context(
            dir.path(),
            &ChangeContextOptions {
                targets: vec![utf8_file.into()],
                depth: 4,
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        build_change_context(
            dir.path(),
            &ChangeContextOptions {
                targets: (0..17).map(|i| format!("src/f_{i}.ts")).collect(),
                ..Default::default()
            }
        )
        .is_err()
    );
}

// SPEC: R6
#[test]
fn change_context_scales_linearly_on_graph_size_and_selector_length() {
    let dir_small = tempfile::tempdir().unwrap();
    let dir_large = tempfile::tempdir().unwrap();
    setup_nm_change_context_repo(dir_small.path(), 8, 4);
    setup_nm_change_context_repo(dir_large.path(), 16, 4);
    let nm_opts = ChangeContextOptions {
        targets: vec!["src/leaf/m_0.ts".into()],
        depth: 1,
        ..Default::default()
    };
    let (nm_small, nm_large) = fastest_pair(
        3,
        || {
            let ctx = build_change_context(dir_small.path(), &nm_opts).unwrap();
            std::hint::black_box(ctx.items.len());
        },
        || {
            let ctx = build_change_context(dir_large.path(), &nm_opts).unwrap();
            std::hint::black_box(ctx.items.len());
        },
    );
    assert!(nm_small >= MIN_SMALL_SECS, "N*M small={nm_small}s");
    let nm_ratio = nm_large / nm_small;
    assert!(
        nm_ratio < 3.5,
        "change_context N*M scaling ratio={nm_ratio:.2} >= 3.5 (small={nm_small:.4}s, large={nm_large:.4}s)"
    );

    let dir_l1 = tempfile::tempdir().unwrap();
    let dir_l2 = tempfile::tempdir().unwrap();
    let p1 = setup_path_len_change_context_repo(dir_l1.path(), 120);
    let p2 = setup_path_len_change_context_repo(dir_l2.path(), 240);
    let o1 = ChangeContextOptions {
        targets: vec![p1],
        ..Default::default()
    };
    let o2 = ChangeContextOptions {
        targets: vec![p2],
        ..Default::default()
    };
    let (l_small, l_large) = fastest_pair(
        3,
        || {
            let ctx = build_change_context(dir_l1.path(), &o1).unwrap();
            std::hint::black_box(ctx.items.len());
        },
        || {
            let ctx = build_change_context(dir_l2.path(), &o2).unwrap();
            std::hint::black_box(ctx.items.len());
        },
    );
    assert!(l_small >= MIN_SMALL_SECS, "L small={l_small}s");
    let l_ratio = l_large / l_small;
    assert!(
        l_ratio < 3.5,
        "change_context path-length scaling ratio={l_ratio:.2} >= 3.5 (small={l_small:.4}s, large={l_large:.4}s)"
    );
}
