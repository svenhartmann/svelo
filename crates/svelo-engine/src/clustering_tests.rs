use std::fs;
use std::path::Path;
use std::process::Command;

use svelo_analysis::{ClusteringConfig, SharedTableSeverity, SignalAvailability, SignalKind};
use svelo_core::SveloError;

use crate::clustering::{DecomposeOptions, analyze_bounded_contexts};
use crate::config::load_config;
use crate::effective::analyze_run_quiet;
use crate::pipeline::Level;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write_two_domain_ts_sources(root: &Path, revision: u32) {
    write(
        root,
        "src/billing/invoice.ts",
        &format!(
            "import {{ Client }} from 'pg';\n\
             import {{ postEntry }} from './ledger';\n\
             import {{ dispatch }} from '../shipping/pack';\n\
             export async function createInvoice(c: Client) {{\n\
               await c.query('INSERT INTO orders (id) VALUES (1)');\n\
               return postEntry({revision}) + dispatch();\n\
             }}\n"
        ),
    );
    write(
        root,
        "src/billing/ledger.ts",
        &format!(
            "import {{ createInvoice }} from './invoice';\n\
             export function postEntry(n: number) {{ return n + {revision} + (createInvoice ? 1 : 0); }}\n"
        ),
    );
    write(
        root,
        "src/shipping/pack.ts",
        "import { Client } from 'pg';\n\
         import { track } from './track';\n\
         export async function loadOrders(c: Client) {\n\
           return c.query('SELECT id FROM orders');\n\
         }\n\
         export function dispatch() { return track(); }\n",
    );
    write(
        root,
        "src/shipping/track.ts",
        "import { dispatch } from './pack';\n\
         export function track() { return dispatch ? 1 : 0; }\n",
    );
}

fn build_four_signal_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    write(
        root,
        "package.json",
        r#"{"name":"demo-monolith","version":"1.0.0","scripts":{"start":"node dist/index.js"},"dependencies":{"pg":"^8.0.0"}}"#,
    );
    write(
        root,
        ".github/CODEOWNERS",
        "/src/billing/ @team-billing\n/src/shipping/ @team-shipping\n",
    );
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Cluster Test"]);
    git(root, &["config", "user.email", "cluster@example.invalid"]);
    git(root, &["config", "commit.gpgsign", "false"]);

    // 4 commits touching billing/invoice.ts and billing/ledger.ts together
    // (which are ALSO statically connected — must be retained!).
    for rev in 1..=4 {
        write_two_domain_ts_sources(root, rev);
        git(root, &["add", "--all"]);
        git(
            root,
            &["commit", "--quiet", "-m", &format!("billing change {rev}")],
        );
    }
    dir
}

#[test]
fn projects_all_four_signals_with_default_conway_evaluation() {
    let dir = build_four_signal_fixture();
    let root = dir.path();
    let run = analyze_run_quiet(root, &load_config(None, root).unwrap(), Level::Module).unwrap();

    let opts = DecomposeOptions {
        depth: Some(0),
        ..Default::default()
    };
    let report =
        analyze_bounded_contexts(root, &run.config, (&run.graph, &run.source_names), &opts)
            .unwrap();
    let sig = |kind: SignalKind| report.signals.iter().find(|s| s.signal == kind).unwrap();

    assert_eq!(
        sig(SignalKind::StaticDep).status,
        SignalAvailability::Available
    );
    assert!(sig(SignalKind::StaticDep).pairs_contributed >= 1);
    assert!(sig(SignalKind::StaticDep).effective_weight > 0.0);
    assert!(matches!(
        sig(SignalKind::CoChange).status,
        SignalAvailability::Available | SignalAvailability::Partial
    ));
    assert!(sig(SignalKind::CoChange).effective_weight > 0.0);
    assert!(matches!(
        sig(SignalKind::SharedTables).status,
        SignalAvailability::Available | SignalAvailability::Partial
    ));
    assert!(sig(SignalKind::SharedTables).pairs_contributed >= 1);
    assert!(sig(SignalKind::SharedTables).effective_weight > 0.0);
    assert_eq!(
        sig(SignalKind::Ownership).status,
        SignalAvailability::Disabled
    );
    assert_eq!(sig(SignalKind::Ownership).effective_weight, 0.0);
    assert!(matches!(
        report.conway_summary.status,
        SignalAvailability::Available | SignalAvailability::Partial
    ));
}

#[test]
fn projects_all_four_signals_with_ownership_opt_in_and_shared_table_warning() {
    let dir = build_four_signal_fixture();
    let root = dir.path();
    let run = analyze_run_quiet(root, &load_config(None, root).unwrap(), Level::File).unwrap();

    let all_four_opts = DecomposeOptions {
        level: Level::File,
        clustering: ClusteringConfig {
            weight_static: 0.4,
            weight_co_change: 0.2,
            weight_shared_tables: 0.2,
            weight_ownership: 0.2,
            ..Default::default()
        },
        ..Default::default()
    };
    let all_four = analyze_bounded_contexts(
        root,
        &run.config,
        (&run.graph, &run.source_names),
        &all_four_opts,
    )
    .unwrap();
    let total_eff: f64 = all_four.signals.iter().map(|s| s.effective_weight).sum();
    assert!((total_eff - 1.0).abs() < 1e-12);
    for s in &all_four.signals {
        assert!(
            matches!(
                s.status,
                SignalAvailability::Available | SignalAvailability::Partial
            ),
            "{:?} should be active: {:?}",
            s.signal,
            s
        );
        assert!(
            s.pairs_contributed >= 1,
            "{:?} should contribute >= 1 pair: {:?}",
            s.signal,
            s
        );
    }

    let split_opts = DecomposeOptions {
        level: Level::File,
        clustering: ClusteringConfig {
            resolution: 1.2,
            weight_static: 0.7,
            weight_co_change: 0.2,
            weight_shared_tables: 0.05,
            weight_ownership: 0.05,
            ..Default::default()
        },
        ..Default::default()
    };
    let split = analyze_bounded_contexts(
        root,
        &run.config,
        (&run.graph, &run.source_names),
        &split_opts,
    )
    .unwrap();
    assert_eq!(split.clusters.len(), 2);
    assert_eq!(split.shared_tables.len(), 1);
    assert_eq!(split.shared_tables[0].table, "orders");
    assert_eq!(split.shared_tables[0].severity, SharedTableSeverity::High);
}

#[test]
fn clean_fallback_without_git_sql_or_codeowners() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    write(
        root,
        "src/alpha/a.ts",
        "import { b } from './b';\nexport const a = b + 1;\n",
    );
    write(
        root,
        "src/alpha/b.ts",
        "import { a } from './a';\nexport const b = a ? 1 : 0;\n",
    );
    write(
        root,
        "src/beta/x.ts",
        "import { y } from './y';\nexport const x = y + 1;\n",
    );
    write(
        root,
        "src/beta/y.ts",
        "import { x } from './x';\nexport const y = x ? 1 : 0;\n",
    );

    let run = analyze_run_quiet(root, &load_config(None, root).unwrap(), Level::File).unwrap();
    let opts = DecomposeOptions {
        level: Level::File,
        ..Default::default()
    };
    let report =
        analyze_bounded_contexts(root, &run.config, (&run.graph, &run.source_names), &opts)
            .unwrap();
    let sig = |kind: SignalKind| report.signals.iter().find(|s| s.signal == kind).unwrap();

    assert_eq!(
        sig(SignalKind::StaticDep).status,
        SignalAvailability::Available
    );
    assert_eq!(sig(SignalKind::StaticDep).effective_weight, 1.0);
    for optional in [
        SignalKind::CoChange,
        SignalKind::SharedTables,
        SignalKind::Ownership,
    ] {
        assert_eq!(sig(optional).status, SignalAvailability::Unavailable);
        assert_eq!(sig(optional).effective_weight, 0.0);
    }
    assert_eq!(
        report.conway_summary.status,
        SignalAvailability::Unavailable
    );
    assert_eq!(report.clusters.len(), 2);
}

#[test]
fn within_scoping_unknown_module_error_and_disable_flags() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    write(
        root,
        "src/app/billing/a.ts",
        "import { b } from './b';\nexport const a = b;\n",
    );
    write(
        root,
        "src/app/billing/b.ts",
        "import { a } from './a';\nexport const b = a;\n",
    );
    write(root, "src/other/c.ts", "export const c = 1;\n");

    let run = analyze_run_quiet(root, &load_config(None, root).unwrap(), Level::Module).unwrap();

    // Unknown --within module fails with SveloError::Analysis.
    let bad = DecomposeOptions {
        within: Some("does/not/exist".into()),
        ..Default::default()
    };
    let err = analyze_bounded_contexts(root, &run.config, (&run.graph, &run.source_names), &bad)
        .unwrap_err();
    assert!(matches!(err, SveloError::Analysis(_)), "{err:?}");

    // Valid --within scopes strictly to `app` and explicit disable flags mark Disabled.
    let scoped = DecomposeOptions {
        within: Some("app".into()),
        level: Level::File,
        enable_git: false,
        enable_tables: false,
        enable_ownership: false,
        ..Default::default()
    };
    let report =
        analyze_bounded_contexts(root, &run.config, (&run.graph, &run.source_names), &scoped)
            .unwrap();
    assert_eq!(report.clusters.len(), 1);
    assert_eq!(
        report.clusters[0].members,
        vec!["app/billing/a.ts", "app/billing/b.ts"]
    );
    assert!(report.unassigned_nodes.is_empty());
    for kind in [
        SignalKind::CoChange,
        SignalKind::SharedTables,
        SignalKind::Ownership,
    ] {
        let s = report.signals.iter().find(|s| s.signal == kind).unwrap();
        assert_eq!(s.status, SignalAvailability::Disabled);
        assert_eq!(s.effective_weight, 0.0);
    }
}
