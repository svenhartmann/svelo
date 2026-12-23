//! Fail-first tests for `preflight` core types and engine orchestration (F1).

use std::fs;
use std::path::Path;
use std::process::Command;

use svelo_core::{
    Config, PreflightEvidenceStatus, PreflightReport, PreflightRiskLevel, PreflightScope,
    PreflightSection,
};

use crate::config::{LoadedConfig, load_config};
use crate::effective::analyze_run_quiet;
use crate::pipeline::Level;
use crate::preflight::{PreflightRequest, build_preflight};
use crate::security::security_fingerprint;
use crate::test_evidence::import_test_evidence;

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_git(root: &Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.email", "alice@example.invalid"]);
    git(root, &["config", "user.name", "Alice"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

fn commit_at(root: &Path, unix_ts: i64, msg: &str) {
    git(root, &["add", "--all"]);
    let date = format!("{unix_ts} +0000");
    let out = Command::new("git")
        .current_dir(root)
        .args(["commit", "--quiet", "-m", msg])
        .env("GIT_AUTHOR_NAME", "Alice")
        .env("GIT_AUTHOR_EMAIL", "alice@example.invalid")
        .env("GIT_COMMITTER_NAME", "Alice")
        .env("GIT_COMMITTER_EMAIL", "alice@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "commit {msg}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn targets_req(targets: &[&str]) -> PreflightRequest {
    PreflightRequest {
        targets: targets.iter().map(|s| (*s).into()).collect(),
        base: None,
        staged: false,
    }
}

fn has_item(section: &PreflightSection, needle: &str) -> bool {
    section.items.iter().any(|item| item.contains(needle))
}

fn setup_ts_project(root: &Path) -> LoadedConfig {
    write(
        root,
        "svelo.toml",
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 1\n[[layers]]\nname = \"app\"\ncontains = [\"app/**\"]\nmay_depend_on = [\"domain\"]\n[[layers]]\nname = \"domain\"\ncontains = [\"domain/**\"]\nmay_depend_on = []\n[[layers]]\nname = \"other\"\ncontains = [\"other/**\"]\nmay_depend_on = []\n",
    );
    write(
        root,
        "src/app/billing/invoice.ts",
        "import { money } from '../../domain/money/money';\nexport const invoice = () => money() + 1;\n",
    );
    write(
        root,
        "src/domain/money/money.ts",
        "export const money = () => 42;\n",
    );
    write(
        root,
        "src/other/unrelated.ts",
        "export const unrelated = () => 7;\n",
    );
    load_config(None, root).expect("test fixture svelo.toml must parse cleanly")
}

fn import_sample_tests(root: &Path, loaded: &LoadedConfig) {
    write(
        root,
        "junit.xml",
        "<testsuite name=\"billing\"><testcase name=\"test_money_rounding\" classname=\"MoneyTest\" time=\"0.02\"/><testcase name=\"test_unrelated\" classname=\"OtherTest\" time=\"0.01\"/></testsuite>",
    );
    write(
        root,
        "test-map.json",
        r#"{"schema_version":1,"tests":[{"name":"test_money_rounding","sources":[{"path":"src/domain/money/money.ts","lines":[1]}]},{"name":"test_unrelated","sources":[{"path":"src/other/unrelated.ts","lines":[1]}]}]}"#,
    );
    let run = analyze_run_quiet(root, loaded, Level::Module).unwrap();
    import_test_evidence(
        root,
        &loaded.config,
        &run.graph,
        Path::new("junit.xml"),
        Some(Path::new("test-map.json")),
        None,
    )
    .unwrap();
}

fn write_security_snapshot(root: &Path, config: &Config, findings: serde_json::Value) {
    let fingerprint = security_fingerprint(root, config).unwrap();
    let payload = serde_json::json!({
        "schema_version": 1, "status": "ready", "scanner": "trivy",
        "scanner_version": "0.76.0", "scanned_at": "2026-12-01T00:00:00Z",
        "database_updated_at": "2026-12-01T00:00:00Z", "fingerprint": fingerprint,
        "packages_scanned": 1,
        "targets": [{"path": "Cargo.lock", "ecosystem": "cargo", "packages": 1}],
        "findings": findings, "diagnostics": []
    });
    write(
        root,
        ".svelo/security.json",
        &serde_json::to_string_pretty(&payload).unwrap(),
    );
}

fn setup_lookalike_repo(root: &Path) -> LoadedConfig {
    init_git(root);
    write(
        root,
        "svelo.toml",
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[review]\ngit_since = \"2024-01-01\"\n[review.hotspot_thresholds]\nmin_lines = 60\n",
    );
    write(
        root,
        ".github/CODEOWNERS",
        "src/billing/pay.ts @team-billing\nsrc/billing/pay_legacy.ts @team-legacy\nsrc/billing_extra/** @team-extra\n",
    );
    write(root, "src/billing/pay.ts", "export const pay = () => 1;\n");
    write(
        root,
        "src/billing_extra/pay.ts",
        "export const extra = () => 2;\n",
    );
    let body = |peer: &str, tag: usize, secret: bool| -> String {
        let mut s = format!("// rev {tag}\nimport {{ ping }} from './{peer}';\n");
        if secret {
            s.push_str(
                "export const DSN = \"postgres://admin:supersecret@db.internal:5432/legacy\";\n",
            );
        }
        s.push_str("export function ping(n: number): number { return n > 0 ? ping(n - 1) : 0; }\n");
        for i in 0..68 {
            s.push_str(&format!("export const pad_{i} = () => {i};\n"));
        }
        s
    };
    let base = 1_750_000_000i64;
    for i in 0..12 {
        write(
            root,
            "src/billing/pay_legacy.ts",
            &body("pay_legacy_peer", i, true),
        );
        write(
            root,
            "src/billing/pay_legacy_peer.ts",
            &body("pay_legacy", i, false),
        );
        commit_at(root, base + (i as i64) * 10 * 86_400, &format!("churn {i}"));
    }
    load_config(None, root).expect("lookalike fixture config must parse")
}

#[test]
fn core_preflight_enums_serialize_and_order_deterministically() {
    use PreflightEvidenceStatus as Ev;
    use PreflightRiskLevel as Risk;
    for (level, expected) in [
        (Risk::Low, "\"low\""),
        (Risk::Medium, "\"medium\""),
        (Risk::High, "\"high\""),
        (Risk::Critical, "\"critical\""),
    ] {
        assert_eq!(serde_json::to_string(&level).unwrap(), expected);
        assert_eq!(serde_json::from_str::<Risk>(expected).unwrap(), level);
    }
    assert!(Risk::Low < Risk::Medium && Risk::Medium < Risk::High && Risk::High < Risk::Critical);
    for (status, expected) in [
        (Ev::Ready, "\"ready\""),
        (Ev::Partial, "\"partial\""),
        (Ev::Stale, "\"stale\""),
        (Ev::NotImported, "\"not_imported\""),
        (Ev::Unavailable, "\"unavailable\""),
    ] {
        assert_eq!(serde_json::to_string(&status).unwrap(), expected);
    }
}

#[test]
fn core_preflight_report_round_trips_with_all_six_sections() {
    use PreflightEvidenceStatus as Ev;
    let sec = |status| PreflightSection {
        status,
        summary: "summary".into(),
        count: (status == Ev::Ready).then_some(1),
        items: vec!["item-a".into()],
    };
    let keys = [
        ("layers_and_rules", Ev::Ready),
        ("impact", Ev::Ready),
        ("tests", Ev::NotImported),
        ("hotspots", Ev::Unavailable),
        ("reviewers", Ev::Unavailable),
        ("security", Ev::NotImported),
    ];
    let report = PreflightReport {
        schema_version: 1,
        risk_level: PreflightRiskLevel::Medium,
        scope: PreflightScope {
            mode: "targets".into(),
            targets: vec!["src/domain/money/money.ts".into()],
            base: None,
            staged: false,
            unresolved_targets: vec![],
        },
        evidence_status: keys.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        layers_and_rules: sec(Ev::Ready),
        impact: sec(Ev::Ready),
        tests: sec(Ev::NotImported),
        hotspots: sec(Ev::Unavailable),
        reviewers: sec(Ev::Unavailable),
        security: sec(Ev::NotImported),
        warnings: vec![],
    };
    let json = serde_json::to_string(&report).unwrap();
    let val: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(keys.iter().all(|(k, _)| val.get(*k).is_some()));
    assert_eq!(
        serde_json::from_str::<PreflightReport>(&json).unwrap(),
        report
    );
}

#[test]
fn targets_mode_maps_layers_impact_reviewers_and_tests_deterministically() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup_ts_project(dir.path());
    write(
        dir.path(),
        ".github/CODEOWNERS",
        "src/domain/** @team-domain\nsrc/app/** @team-app\nsrc/other/** @team-other\n",
    );
    import_sample_tests(dir.path(), &loaded);

    let request = targets_req(&["src/domain/money/money.ts"]);
    let report = build_preflight(dir.path(), &loaded.config, &request).unwrap();
    let repeat = build_preflight(dir.path(), &loaded.config, &request).unwrap();
    assert_eq!(
        serde_json::to_string(&report).unwrap(),
        serde_json::to_string(&repeat).unwrap()
    );
    assert_eq!(report.scope.mode, "targets");
    assert_eq!(report.scope.targets, vec!["src/domain/money/money.ts"]);
    assert_eq!(
        report.layers_and_rules.status,
        PreflightEvidenceStatus::Ready
    );
    assert!(
        has_item(&report.layers_and_rules, "domain")
            || report.layers_and_rules.summary.contains("domain")
    );
    assert!(has_item(&report.impact, "invoice.ts"));
    assert!(matches!(
        report.tests.status,
        PreflightEvidenceStatus::Ready | PreflightEvidenceStatus::Partial
    ));
    assert!(has_item(&report.tests, "test_money_rounding"));
    assert!(!has_item(&report.tests, "test_unrelated"));
    assert_eq!(report.reviewers.status, PreflightEvidenceStatus::Ready);
    assert!(has_item(&report.reviewers, "@team-domain"));
    assert!(!has_item(&report.reviewers, "@team-other"));
}

#[test]
fn base_ref_mode_selects_changed_files_from_git_diff() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let loaded = setup_ts_project(dir.path());
    write(
        dir.path(),
        ".github/CODEOWNERS",
        "src/domain/** @team-domain\nsrc/other/** @team-other\n",
    );
    commit_at(dir.path(), 1_760_000_000, "initial");
    write(
        dir.path(),
        "src/domain/money/money.ts",
        "export const money = () => 99;\n",
    );
    commit_at(dir.path(), 1_760_003_600, "update money");

    let request = PreflightRequest {
        targets: vec![],
        base: Some("HEAD~1".into()),
        staged: false,
    };
    let report = build_preflight(dir.path(), &loaded.config, &request).unwrap();
    assert_eq!(report.scope.mode, "base");
    assert_eq!(report.scope.base.as_deref(), Some("HEAD~1"));
    assert_eq!(report.scope.targets, vec!["src/domain/money/money.ts"]);
    assert!(has_item(&report.reviewers, "@team-domain"));
    assert!(!has_item(&report.reviewers, "@team-other"));
}

#[test]
fn staged_mode_reads_only_git_index_changes_and_ignores_unstaged_edits() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let loaded = setup_ts_project(dir.path());
    write(
        dir.path(),
        ".github/CODEOWNERS",
        "src/domain/** @team-domain\nsrc/other/** @team-other\n",
    );
    commit_at(dir.path(), 1_760_000_000, "initial");
    write(
        dir.path(),
        "src/domain/money/money.ts",
        "export const money = () => 100;\n",
    );
    git(dir.path(), &["add", "src/domain/money/money.ts"]);
    write(
        dir.path(),
        "src/other/unrelated.ts",
        "export const unrelated = () => 999;\n",
    );

    let request = PreflightRequest {
        targets: vec![],
        base: None,
        staged: true,
    };
    let report = build_preflight(dir.path(), &loaded.config, &request).unwrap();
    assert_eq!(report.scope.mode, "staged");
    assert!(report.scope.staged);
    assert_eq!(report.scope.targets, vec!["src/domain/money/money.ts"]);
    assert!(has_item(&report.reviewers, "@team-domain"));
    assert!(!has_item(&report.reviewers, "@team-other"));
}

#[test]
fn missing_evidence_sources_are_marked_not_imported_or_unavailable_never_clean() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup_ts_project(dir.path());
    let req = targets_req(&["src/other/unrelated.ts"]);
    let report = build_preflight(dir.path(), &loaded.config, &req).unwrap();

    let expected = [
        ("tests", &report.tests, PreflightEvidenceStatus::NotImported),
        (
            "reviewers",
            &report.reviewers,
            PreflightEvidenceStatus::Unavailable,
        ),
        (
            "security",
            &report.security,
            PreflightEvidenceStatus::NotImported,
        ),
    ];
    let json = serde_json::to_value(&report).unwrap();
    for (key, section, status) in expected {
        assert_eq!(report.evidence_status.get(key), Some(&status), "{key}");
        assert_eq!(section.status, status, "{key}");
        assert_eq!(section.count, None, "{key} must not fabricate 0");
        assert!(!section.summary.to_ascii_lowercase().contains("clean"));
        assert!(json[key].get("count").is_none(), "{key}: {}", json[key]);
    }
}

#[test]
fn stale_test_and_security_snapshots_are_explicitly_marked_stale() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup_ts_project(dir.path());
    write(dir.path(), "Cargo.lock", "version = 3\n");
    write_security_snapshot(dir.path(), &loaded.config, serde_json::json!([]));
    import_sample_tests(dir.path(), &loaded);

    write(
        dir.path(),
        "src/domain/money/money.ts",
        "// edited after import\nexport const money = () => 43;\n",
    );
    write(dir.path(), "Cargo.lock", "version = 3\n# changed\n");

    let req = targets_req(&["src/domain/money/money.ts"]);
    let report = build_preflight(dir.path(), &loaded.config, &req).unwrap();
    assert_eq!(
        report.evidence_status.get("tests"),
        Some(&PreflightEvidenceStatus::Stale)
    );
    assert_eq!(report.tests.status, PreflightEvidenceStatus::Stale);
    assert_eq!(
        report.evidence_status.get("security"),
        Some(&PreflightEvidenceStatus::Stale)
    );
    assert_eq!(report.security.status, PreflightEvidenceStatus::Stale);
}

#[test]
fn risk_level_escalates_on_layer_violation_and_critical_security_finding() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup_ts_project(dir.path());
    let clean = build_preflight(
        dir.path(),
        &loaded.config,
        &targets_req(&["src/other/unrelated.ts"]),
    )
    .unwrap();
    assert_eq!(clean.risk_level, PreflightRiskLevel::Low);

    write(
        dir.path(),
        "src/domain/money/money.ts",
        "import { invoice } from '../../app/billing/invoice';\nexport const money = () => invoice();\n",
    );
    let violated = build_preflight(
        dir.path(),
        &loaded.config,
        &targets_req(&["src/domain/money/money.ts"]),
    )
    .unwrap();
    assert!(violated.risk_level >= PreflightRiskLevel::High);
    assert!(!violated.layers_and_rules.items.is_empty());

    write(
        dir.path(),
        "src/domain/money/money.ts",
        "export const DSN = \"postgres://admin:supersecret@db.internal:5432/prod\";\nexport const money = () => 1;\n",
    );
    write(dir.path(), "Cargo.lock", "version = 3\n");
    write_security_snapshot(
        dir.path(),
        &loaded.config,
        serde_json::json!([{
            "id": "CVE-2026-99999", "package": "demo", "installed_version": "1.0.0",
            "fixed_version": "1.0.1", "ecosystem": "cargo", "severity": "critical",
            "title": "Remote code execution", "url": null, "targets": ["Cargo.lock"]
        }]),
    );
    let critical = build_preflight(
        dir.path(),
        &loaded.config,
        &targets_req(&["Cargo.lock", "src/domain/money/money.ts"]),
    )
    .unwrap();
    assert_eq!(critical.risk_level, PreflightRiskLevel::Critical);
    assert!(has_item(&critical.security, "CVE-2026-99999"));
    assert!(
        has_item(&critical.security, "hardcoded-connection-credentials")
            || has_item(&critical.security, "money.ts")
    );
}

#[test]
fn lookalike_unrelated_files_do_not_leak_into_reviewers_hotspots_or_security() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup_lookalike_repo(dir.path());

    let clean = build_preflight(
        dir.path(),
        &loaded.config,
        &targets_req(&["src/billing/pay.ts"]),
    )
    .unwrap();
    assert!(has_item(&clean.reviewers, "@team-billing"));
    assert!(!has_item(&clean.reviewers, "@team-legacy"));
    assert!(!has_item(&clean.reviewers, "@team-extra"));
    assert!(!has_item(&clean.hotspots, "pay_legacy"));
    assert!(!has_item(&clean.hotspots, "billing_extra"));
    assert!(!has_item(&clean.security, "pay_legacy"));

    let legacy = build_preflight(
        dir.path(),
        &loaded.config,
        &targets_req(&["src/billing/pay_legacy.ts"]),
    )
    .unwrap();
    assert!(has_item(&legacy.reviewers, "@team-legacy"));
    assert!(has_item(&legacy.hotspots, "pay_legacy"));
    assert!(has_item(&legacy.security, "pay_legacy"));
}

#[test]
fn rejects_flag_injection_git_refs_path_traversal_and_invalid_request_modes() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let loaded = setup_ts_project(dir.path());
    commit_at(dir.path(), 1_760_000_000, "initial");

    for bad_ref in [
        "--exec=touch /tmp/pwn",
        "--upload-pack=id",
        "-n",
        "HEAD\0bad",
        "nonexistent-ref-xyz-12345",
    ] {
        let req = PreflightRequest {
            targets: vec![],
            base: Some(bad_ref.into()),
            staged: false,
        };
        assert!(build_preflight(dir.path(), &loaded.config, &req).is_err());
    }
    for bad_target in ["../outside.ts", "/etc/passwd", "src/a\0b.ts", ""] {
        let req = targets_req(&[bad_target]);
        assert!(build_preflight(dir.path(), &loaded.config, &req).is_err());
    }
    assert!(build_preflight(dir.path(), &loaded.config, &PreflightRequest::default()).is_err());
    let combined = PreflightRequest {
        targets: vec![],
        base: Some("HEAD".into()),
        staged: true,
    };
    assert!(build_preflight(dir.path(), &loaded.config, &combined).is_err());
}

mod test_impact_resolution {
    use super::*;

    #[test]
    fn tests_section_resolves_reverse_static_dependents_without_direct_mapping() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup_ts_project(dir.path());
        write(
            dir.path(),
            "junit.xml",
            "<testsuite name=\"billing\"><testcase name=\"test_invoice_total\" classname=\"InvoiceTest\" time=\"0.02\"/><testcase name=\"test_unrelated\" classname=\"OtherTest\" time=\"0.01\"/></testsuite>",
        );
        // Only the reverse dependent (invoice.ts) and unrelated.ts have mappings; money.ts does not.
        write(
            dir.path(),
            "test-map.json",
            r#"{"schema_version":1,"tests":[{"name":"test_invoice_total","sources":[{"path":"src/app/billing/invoice.ts","lines":[1]}]},{"name":"test_unrelated","sources":[{"path":"src/other/unrelated.ts","lines":[1]}]}]}"#,
        );
        let run = analyze_run_quiet(dir.path(), &loaded, Level::Module).unwrap();
        import_test_evidence(
            dir.path(),
            &loaded.config,
            &run.graph,
            Path::new("junit.xml"),
            Some(Path::new("test-map.json")),
            None,
        )
        .unwrap();

        let report = build_preflight(
            dir.path(),
            &loaded.config,
            &targets_req(&["src/domain/money/money.ts"]),
        )
        .unwrap();
        assert!(
            has_item(&report.tests, "test_invoice_total"),
            "expected reverse-dependent test in {:?}",
            report.tests
        );
        assert!(has_item(&report.tests, "mapped_static_dependent"));
        assert!(!has_item(&report.tests, "test_unrelated"));
        assert_eq!(report.tests.count, Some(1));
    }

    #[test]
    fn tests_section_marks_unavailable_when_staged_changes_exceed_256_targets() {
        let dir = tempfile::tempdir().unwrap();
        init_git(dir.path());
        let loaded = setup_ts_project(dir.path());
        commit_at(dir.path(), 1_760_000_000, "initial");
        import_sample_tests(dir.path(), &loaded);

        for i in 0..260 {
            write(dir.path(), &format!("docs/note_{i:03}.txt"), "note\n");
        }
        git(dir.path(), &["add", "docs"]);

        let staged_req = PreflightRequest {
            targets: vec![],
            base: None,
            staged: true,
        };
        let report = build_preflight(dir.path(), &loaded.config, &staged_req).unwrap();
        assert_eq!(report.scope.targets.len(), 260);
        assert_eq!(report.tests.status, PreflightEvidenceStatus::Unavailable);
        assert_eq!(
            report.evidence_status.get("tests"),
            Some(&PreflightEvidenceStatus::Unavailable)
        );
        assert_eq!(report.tests.count, None, "must not fabricate 0");
        assert!(
            serde_json::to_value(&report).unwrap()["tests"]
                .get("count")
                .is_none()
        );
        assert!(!report.tests.summary.to_ascii_lowercase().contains("clean"));

        // Also stays Unavailable (never Stale/Partial with fabricated count) when tests.json is stale.
        write(
            dir.path(),
            "src/domain/money/money.ts",
            "// stale edit\nexport const money = () => 99;\n",
        );
        git(dir.path(), &["add", "src/domain/money/money.ts"]);
        let stale_report = build_preflight(dir.path(), &loaded.config, &staged_req).unwrap();
        assert_eq!(
            stale_report.tests.status,
            PreflightEvidenceStatus::Unavailable
        );
        assert_eq!(stale_report.tests.count, None);
    }
}

mod layer_pairs {
    use super::*;

    /// 12 violations `ui/sNN.ts -> db/tNN.ts` plus two clean files in `ui`.
    fn setup(root: &Path, depth: u8, ui_globs: &str, may_depend_on: &str) -> LoadedConfig {
        write(
            root,
            "svelo.toml",
            &format!(
                "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = {depth}\n[[layers]]\nname = \"ui\"\ncontains = [{ui_globs}]\nmay_depend_on = [{may_depend_on}]\n[[layers]]\nname = \"db\"\ncontains = [\"db\", \"db/**\"]\nmay_depend_on = []\n"
            ),
        );
        for i in 1..=12 {
            write(
                root,
                &format!("src/db/t{i:02}.ts"),
                &format!("export const t{i:02} = () => {i};\n"),
            );
            write(
                root,
                &format!("src/ui/s{i:02}.ts"),
                &format!(
                    "import {{ t{i:02} }} from '../db/t{i:02}';\nexport const s{i:02} = () => t{i:02}();\n"
                ),
            );
        }
        write(root, "src/ui/s1.ts", "export const s1 = () => 1;\n");
        write(root, "src/ui/clean.ts", "export const clean = () => 0;\n");
        load_config(None, root).expect("layer fixture svelo.toml must parse")
    }

    const UI: &str = "\"ui\", \"ui/**\"";

    fn run(root: &Path, loaded: &LoadedConfig, target: &str) -> PreflightReport {
        build_preflight(root, &loaded.config, &targets_req(&[target])).unwrap()
    }

    fn layer_hits(report: &PreflightReport) -> Vec<&String> {
        report
            .layers_and_rules
            .items
            .iter()
            .filter(|item| item.contains("] layer-"))
            .collect()
    }

    fn assert_only_edge_12(report: &PreflightReport) {
        let hits = layer_hits(report);
        assert_eq!(hits.len(), 1, "{:?}", report.layers_and_rules);
        assert!(hits[0].starts_with("[error] "), "{hits:?}");
        assert!(hits[0].contains("ui/s12.ts -> db/t12.ts"), "{hits:?}");
        assert!(report.risk_level >= PreflightRiskLevel::High);
    }

    #[test]
    fn source_of_the_twelfth_violation_is_high_risk() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 5, UI, "");
        assert_only_edge_12(&run(dir.path(), &loaded, "src/ui/s12.ts"));
    }

    #[test]
    fn target_of_the_twelfth_violation_is_high_risk() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 5, UI, "");
        assert_only_edge_12(&run(dir.path(), &loaded, "src/db/t12.ts"));
    }

    /// Guard: in the module view the pair's evidence stops at 10 refs, `s12` must not fall off.
    #[test]
    fn module_view_keeps_the_finding_for_the_twelfth_file() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 0, UI, "");
        let report = run(dir.path(), &loaded, "src/ui/s12.ts");
        assert!(
            !layer_hits(&report).is_empty(),
            "{:?}",
            report.layers_and_rules
        );
        assert!(report.risk_level >= PreflightRiskLevel::High);
    }

    #[test]
    fn clean_files_of_the_same_layer_pair_get_no_finding() {
        for depth in [5, 0] {
            let dir = tempfile::tempdir().unwrap();
            let loaded = setup(dir.path(), depth, UI, "");
            // `ui/s1.ts` is also a name lookalike of the violating `ui/s12.ts`.
            for target in ["src/ui/clean.ts", "src/ui/s1.ts"] {
                let report = run(dir.path(), &loaded, target);
                assert!(
                    layer_hits(&report).is_empty(),
                    "depth {depth} {target}: {:?}",
                    report.layers_and_rules
                );
                assert!(report.risk_level < PreflightRiskLevel::High);
            }
        }
    }

    #[test]
    fn allowed_layer_dependency_is_no_finding() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 5, UI, "\"db\"");
        let report = run(dir.path(), &loaded, "src/ui/s12.ts");
        assert!(
            layer_hits(&report).is_empty(),
            "{:?}",
            report.layers_and_rules
        );
    }

    #[test]
    fn layer_globs_naming_only_the_module_still_apply() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 0, "\"ui\"", "");
        let report = run(dir.path(), &loaded, "src/ui/s03.ts");
        assert!(
            !layer_hits(&report).is_empty(),
            "{:?}",
            report.layers_and_rules
        );
        assert!(report.risk_level >= PreflightRiskLevel::High);
    }

    #[test]
    fn printed_violations_are_capped_and_the_total_stays_exact() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), 5, UI, "");
        for i in 0..120 {
            write(
                dir.path(),
                &format!("src/ui/x{i:03}.ts"),
                &format!("import {{ t01 }} from '../db/t01';\nexport const x{i} = () => t01();\n"),
            );
        }
        let report = run(dir.path(), &loaded, "src/db/t01.ts");
        // 120 new importers plus `ui/s01.ts`.
        assert_eq!(report.layers_and_rules.count, Some(121));
        assert_eq!(layer_hits(&report).len(), 100);
        let notice = "21 more layer violation(s) not listed".to_string();
        assert!(report.layers_and_rules.items.contains(&notice));
    }
}

/// Package imports end at the `<pkg>/*` pseudo node, not at a file.
mod layer_package_imports {
    use super::*;

    fn setup(
        root: &Path,
        lang: &str,
        roots: &str,
        depth: u8,
        files: &[(&str, &str)],
        db_globs: &str,
    ) -> LoadedConfig {
        write(
            root,
            "svelo.toml",
            &format!(
                "derive_layers = false\n[project]\nsource_roots = [{roots}]\nlanguages = [\"{lang}\"]\n[modules]\ndepth = {depth}\n[[layers]]\nname = \"ui\"\ncontains = [\"ui\", \"ui/**\", \"app/ui/**\", \"Ui\", \"Ui/**\"]\nmay_depend_on = []\n[[layers]]\nname = \"db\"\ncontains = [{db_globs}]\nmay_depend_on = []\n"
            ),
        );
        for (path, content) in files {
            write(root, path, content);
        }
        load_config(None, root).expect("package fixture svelo.toml must parse")
    }

    fn hits(root: &Path, loaded: &LoadedConfig, target: &str) -> Vec<String> {
        let report = build_preflight(root, &loaded.config, &targets_req(&[target])).unwrap();
        let hits: Vec<String> = report
            .layers_and_rules
            .items
            .into_iter()
            .filter(|item| item.contains("] layer-"))
            .collect();
        assert_eq!(
            report.risk_level >= PreflightRiskLevel::High,
            !hits.is_empty(),
            "{target}: {hits:?}"
        );
        hits
    }

    const DB: &str = "\"db\", \"db/**\", \"lib/db/**\"";

    #[test]
    fn a_go_package_import_touches_the_files_of_the_package_only() {
        let files = [
            ("go.mod", "module example.org/app\n"),
            (
                "src/ui/s.go",
                "package ui\nimport \"example.org/app/src/db\"\nvar S = db.T\n",
            ),
            ("src/db/t.go", "package db\nvar T = 1\n"),
            ("src/db/sub/u.go", "package sub\nvar U = 1\n"),
            ("src/api/a.go", "package api\nvar A = 1\n"),
        ];
        for (depth, pair) in [(0, "ui -> db"), (5, "ui/s.go -> db/*")] {
            let dir = tempfile::tempdir().unwrap();
            let loaded = setup(dir.path(), "go", "\"src\"", depth, &files, DB);
            let found = hits(dir.path(), &loaded, "src/db/t.go");
            assert_eq!(found, [format!("[error] layer-1: {pair}")], "depth {depth}");
            // Guards: subfolder, other package, and the folder itself (no file, as before).
            for target in ["src/db/sub/u.go", "src/api/a.go", "src/db"] {
                let found = hits(dir.path(), &loaded, target);
                assert!(found.is_empty(), "depth {depth} {target}: {found:?}");
            }
        }
    }

    #[test]
    fn a_java_star_import_touches_the_files_of_the_package() {
        let files = [
            (
                "src/S.java",
                "package app.ui;\nimport lib.db.*;\nclass S {}\n",
            ),
            ("src/T.java", "package lib.db;\npublic class T {}\n"),
            // A second file, so the star import cannot name a single one.
            ("src/U.java", "package lib.db;\npublic class U {}\n"),
        ];
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), "java", "\"src\"", 5, &files, DB);
        let found = hits(dir.path(), &loaded, "src/T.java");
        assert_eq!(found, ["[error] layer-1: app/ui/S.java -> lib/db/*"]);
    }

    #[test]
    fn a_root_package_import_touches_the_root_files() {
        let files = [
            ("go.mod", "module example.org/app\n"),
            (
                "ui/s.go",
                "package ui\nimport \"example.org/app\"\nvar S = app.T\n",
            ),
            ("t.go", "package app\nvar T = 1\n"),
        ];
        let dir = tempfile::tempdir().unwrap();
        let loaded = setup(dir.path(), "go", "", 5, &files, "\"t.go\", \"/*\"");
        let found = hits(dir.path(), &loaded, "t.go");
        assert_eq!(found, ["[error] layer-1: ui/s.go -> /*"]);
    }

    /// A Swift `import` stands for the whole SPM target, subfolders included.
    #[test]
    fn a_swift_import_touches_the_files_in_subfolders_of_the_target() {
        let files = [
            (
                "Package.swift",
                "let p = Package(name: \"app\", targets: [.target(name: \"Ui\"), .target(name: \"Api\"), .target(name: \"Core\"), .target(name: \"Deep\", path: \"Sources/Core/Deep\")])\n",
            ),
            ("Sources/Ui/S.swift", "import Core\nstruct S {}\n"),
            ("Sources/Ui/T.swift", "import Deep\nstruct T {}\n"),
            ("Sources/Core/Model/A.swift", "struct A {}\n"),
            ("Sources/Core/Deep/Sub/D.swift", "struct D {}\n"),
            ("Sources/Api/Model/B.swift", "struct B {}\n"),
        ];
        let globs = "\"Core\", \"Core/**\"";
        for (depth, core, deep) in [
            (0, "Ui -> Core", "Ui -> Core"),
            (5, "Ui/S.swift -> Core/*", "Ui/T.swift -> Core/Deep/*"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let loaded = setup(root, "swift", "\"Sources\"", depth, &files, globs);
            let found = hits(root, &loaded, "Sources/Core/Model/A.swift");
            assert_eq!(found, [format!("[error] layer-1: {core}")], "depth {depth}");
            // Guards: the deeper, imported target and another target.
            let found = hits(root, &loaded, "Sources/Core/Deep/Sub/D.swift");
            assert_eq!(found, [format!("[error] layer-1: {deep}")], "depth {depth}");
            let found = hits(root, &loaded, "Sources/Api/Model/B.swift");
            assert!(found.is_empty(), "depth {depth}: {found:?}");
        }
    }

    /// The graph names a file after its first namespace; imports of the others must still count.
    fn second_namespace(lang: &str, x: (&str, &str), s: (&str, &str), first: &str) {
        for (depth, pair) in [(0, "Ui -> App".to_string()), (5, first.to_string())] {
            let dir = tempfile::tempdir().unwrap();
            let loaded = setup(
                dir.path(),
                lang,
                "\"src\"",
                depth,
                &[x, s],
                "\"App\", \"App/**\"",
            );
            let found = hits(dir.path(), &loaded, x.0);
            assert_eq!(found, [format!("[error] layer-1: {pair}")], "depth {depth}");
        }
    }

    #[test]
    fn a_csharp_using_of_a_second_namespace_touches_the_file() {
        let using = ("src/S.cs", "namespace Ui;\nusing App.Second;\nclass S {}\n");
        for (x, pair) in [
            (
                "namespace App.First\n{\n}\nnamespace App.Second\n{\n    class T {}\n}\n",
                "Ui/S.cs -> App/Second/*",
            ),
            (
                "namespace App\n{\n    namespace Second\n    {\n        class T {}\n    }\n}\n",
                "Ui/S.cs -> App/Second/*",
            ),
        ] {
            second_namespace("cs", ("src/x.cs", x), using, pair);
        }
    }

    #[test]
    fn a_php_use_of_a_second_namespace_touches_the_file() {
        second_namespace(
            "php",
            (
                "src/x.php",
                "<?php\nnamespace App\\First {\n}\nnamespace App\\Second {\n    class T {}\n}\n",
            ),
            (
                "src/S.php",
                "<?php\nnamespace Ui;\nuse App\\Second\\T;\nclass S {}\n",
            ),
            "Ui/S.php -> App/Second/*",
        );
    }

    /// Guards: an undeclared namespace, and the same namespaces in another project.
    #[test]
    fn a_second_namespace_counts_only_where_it_is_declared() {
        const X: &str = "namespace App.First\n{\n}\nnamespace App.Second\n{\n    class T {}\n}\n";
        let using = |ns: &str| format!("namespace Ui;\nusing {ns};\nclass S {{}}\n");
        let globs = "\"App\", \"App/**\"";

        let dir = tempfile::tempdir().unwrap();
        let third = using("App.Third");
        let files = [
            ("src/x.cs", X),
            ("src/y.cs", "namespace App.Third;\nclass Y {}\n"),
            ("src/z.cs", "namespace App.Third;\nclass Z {}\n"),
            ("src/S.cs", third.as_str()),
        ];
        let loaded = setup(dir.path(), "cs", "\"src\"", 5, &files, globs);
        let found = hits(dir.path(), &loaded, "src/x.cs");
        assert!(found.is_empty(), "{found:?}");

        let dir = tempfile::tempdir().unwrap();
        let second = using("App.Second");
        let files = [
            ("a/a.csproj", "<Project />\n"),
            ("b/b.csproj", "<Project />\n"),
            ("a/x.cs", X),
            ("b/x.cs", X),
            ("a/S.cs", second.as_str()),
        ];
        let globs = "\"*/App\", \"*/App/**\"";
        setup(dir.path(), "cs", "", 5, &files, globs);
        let config = std::fs::read_to_string(dir.path().join("svelo.toml"))
            .unwrap()
            .replace("\"Ui/**\"", "\"Ui/**\", \"*/Ui/**\"");
        write(dir.path(), "svelo.toml", &config);
        let loaded = load_config(None, dir.path()).unwrap();
        let found = hits(dir.path(), &loaded, "a/x.cs");
        assert_eq!(found, ["[error] layer-1: a/Ui/S.cs -> a/App/Second/*"]);
        let found = hits(dir.path(), &loaded, "b/x.cs");
        assert!(found.is_empty(), "{found:?}");
    }
}
