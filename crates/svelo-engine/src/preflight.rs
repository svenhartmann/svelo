//! Deterministic `svelo preflight` orchestration (F1).
//!
//! Bundles six pre-change risk signals for explicit `targets`, a Git `base` ref,
//! or the Git `staged` index in one pass:
//! 1. `layers_and_rules` — affected layers, dependency/fitness rules, and violations
//! 2. `impact` — reverse file dependents and cross-layer impact nodes
//! 3. `tests` — impacted test recommendations from `.svelo/tests.json`
//! 4. `hotspots` — correlated 5D hotspot profiles for target files
//! 5. `reviewers` — exact CODEOWNERS matches for target files
//! 6. `security` — dependency vulnerabilities, hardcoded credentials, and boundary findings

use std::collections::BTreeMap;
use std::path::Path;

use svelo_core::{
    CanonicalPath, Config, ConfigSource, PREFLIGHT_SCHEMA_VERSION, PreflightReport, SveloError,
};

use crate::config::LoadedConfig;
use crate::effective::analyze_run_quiet;
use crate::pipeline::{Level, NamedGraph};
use crate::review_sources::collect_review_sources;

mod risks;
mod scope;
mod signals;

pub use scope::PreflightRequest;

/// Build a deterministic preflight risk report over `root` for `request`.
#[tracing::instrument(skip_all)]
pub fn build_preflight(
    root: &Path,
    config: &Config,
    request: &PreflightRequest,
) -> Result<PreflightReport, SveloError> {
    scope::validate_request(request)?;
    let canonical = root.canonical()?;
    let raw_scope = scope::resolve_raw_scope(&canonical, request)?;
    let loaded = declared_loaded(config);
    let run = analyze_run_quiet(&canonical, &loaded, Level::Module)?;
    let targets = scope::TargetSet::map_to_graph(raw_scope, &canonical, &run)?;
    let sources = collect_review_sources(
        &canonical,
        &run.config,
        NamedGraph::from((&run.graph, &run.source_names)),
        &run.config.review.git_since,
    )?;

    let mut risk = risks::RiskAccumulator::new();
    let mut warnings = Vec::new();
    let layers_and_rules =
        risks::build_layers_and_rules(&canonical, &run, &targets, &mut risk, &mut warnings)?;
    let impact = signals::build_impact(&canonical, &run, &targets, &mut risk);
    let tests = risks::build_tests(&canonical, &run, &targets, &mut warnings);
    let hotspots = signals::build_hotspots(&canonical, &run, &targets, &sources, &mut risk)?;
    let reviewers = signals::build_reviewers(&canonical, &run, &targets, &sources, &mut risk)?;
    let security = risks::build_security(&canonical, &run, &targets, &mut risk);

    let evidence_status = BTreeMap::from([
        ("hotspots".into(), hotspots.status),
        ("impact".into(), impact.status),
        ("layers_and_rules".into(), layers_and_rules.status),
        ("reviewers".into(), reviewers.status),
        ("security".into(), security.status),
        ("tests".into(), tests.status),
    ]);

    Ok(PreflightReport {
        schema_version: PREFLIGHT_SCHEMA_VERSION,
        risk_level: risk.level,
        scope: targets.scope,
        evidence_status,
        layers_and_rules,
        impact,
        tests,
        hotspots,
        reviewers,
        security,
        warnings,
    })
}

fn declared_loaded(config: &Config) -> LoadedConfig {
    let mut sources = BTreeMap::new();
    if config.project.languages != ["auto"] {
        sources.insert("project".into(), ConfigSource::Declared);
    }
    sources.insert("modules".into(), ConfigSource::Declared);
    if !config.layers.is_empty() || !config.derive_layers {
        sources.insert("layers".into(), ConfigSource::Declared);
    }
    LoadedConfig {
        config: config.clone(),
        sources,
    }
}

#[cfg(test)]
mod decoupling_tests;

#[cfg(test)]
mod characterization_tests {
    use std::fs;
    use std::path::Path;

    use svelo_core::{Config, LayerConfig, PreflightEvidenceStatus, PreflightRiskLevel};
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    use super::{PreflightRequest, build_preflight};

    fn write_file(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn ts_config(layers: Vec<LayerConfig>) -> Config {
        let mut cfg = Config {
            derive_layers: false,
            layers,
            ..Config::default()
        };
        cfg.project.source_roots = vec!["src".into()];
        cfg.project.languages = vec!["ts".into()];
        cfg.modules.depth = 1;
        cfg
    }

    fn setup_nm_preflight_repo(root: &Path, n_apps: usize, m_domains: usize) -> Config {
        for j in 0..m_domains {
            write_file(
                root,
                &format!("src/domain/d_{j}.ts"),
                &format!("export const dom_{j} = () => {j};\n"),
            );
        }
        for i in 0..n_apps {
            let mut body = String::new();
            for j in 0..m_domains {
                body.push_str(&format!("import {{ dom_{j} }} from '../domain/d_{j}';\n"));
            }
            body.push_str(&format!("export const app_{i} = () => dom_0() + {i};\n"));
            write_file(root, &format!("src/app/a_{i}.ts"), &body);
        }
        ts_config(vec![
            LayerConfig {
                name: "app".into(),
                contains: vec!["app/**".into()],
                may_depend_on: vec!["domain".into()],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "domain".into(),
                contains: vec!["domain/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
        ])
    }

    // SPEC: R6
    #[test]
    fn preflight_characterization_preserves_layers_impact_reviewers_utf8_and_rejects_bad_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let utf8_app = "src/app/café_€_🦀.ts";
        write_file(
            dir.path(),
            utf8_app,
            "import { money } from '../domain/money';\nimport { secret } from '../forbidden/secret';\nexport const run = () => money() + secret();\n",
        );
        write_file(
            dir.path(),
            "src/domain/money.ts",
            "export const money = () => 42;\n",
        );
        write_file(
            dir.path(),
            "src/forbidden/secret.ts",
            "export const secret = () => 99;\n",
        );
        write_file(
            dir.path(),
            "src/other/money_lookalike.ts",
            "export const money = () => 0;\n",
        );
        write_file(
            dir.path(),
            ".github/CODEOWNERS",
            "src/domain/** @team-domain\nsrc/other/** @team-other\n",
        );
        let cfg = ts_config(vec![
            LayerConfig {
                name: "app".into(),
                contains: vec!["app/**".into()],
                may_depend_on: vec!["domain".into()],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "domain".into(),
                contains: vec!["domain/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "forbidden".into(),
                contains: vec!["forbidden/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
            LayerConfig {
                name: "other".into(),
                contains: vec!["other/**".into()],
                may_depend_on: vec![],
                ..LayerConfig::default()
            },
        ]);

        let app_req = PreflightRequest {
            targets: vec![utf8_app.into()],
            base: None,
            staged: false,
        };
        let app_report = build_preflight(dir.path(), &cfg, &app_req).unwrap();
        let app_repeat = build_preflight(dir.path(), &cfg, &app_req).unwrap();
        assert_eq!(
            serde_json::to_string(&app_report).unwrap(),
            serde_json::to_string(&app_repeat).unwrap()
        );
        assert!(app_report.risk_level >= PreflightRiskLevel::High);
        assert_eq!(
            app_report.layers_and_rules.status,
            PreflightEvidenceStatus::Ready
        );
        assert_eq!(
            app_report.tests.status,
            PreflightEvidenceStatus::NotImported
        );
        assert_eq!(
            app_report.security.status,
            PreflightEvidenceStatus::NotImported
        );
        assert!(
            !app_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-other"))
        );

        let domain_req = PreflightRequest {
            targets: vec!["src/domain/money.ts".into()],
            base: None,
            staged: false,
        };
        let domain_report = build_preflight(dir.path(), &cfg, &domain_req).unwrap();
        assert!(
            domain_report
                .impact
                .items
                .iter()
                .any(|item| item.contains("café_€_🦀.ts")),
            "reverse dependent UTF-8 file must appear in impact: {:?}",
            domain_report.impact
        );
        assert_eq!(
            domain_report.reviewers.status,
            PreflightEvidenceStatus::Ready
        );
        assert!(
            domain_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-domain"))
        );
        assert!(
            !domain_report
                .reviewers
                .items
                .iter()
                .any(|item| item.contains("@team-other")),
            "lookalike owner must not leak into reviewers"
        );

        let oversized = format!("src/{}.ts", "a".repeat(1025));
        for bad_target in [
            "../outside.ts",
            "/etc/passwd",
            "src/a\0b.ts",
            "",
            oversized.as_str(),
        ] {
            let req = PreflightRequest {
                targets: vec![bad_target.into()],
                base: None,
                staged: false,
            };
            assert!(build_preflight(dir.path(), &cfg, &req).is_err());
        }
        assert!(
            build_preflight(
                dir.path(),
                &cfg,
                &PreflightRequest {
                    targets: vec![],
                    base: Some("--upload-pack=id".into()),
                    staged: false,
                }
            )
            .is_err()
        );
        assert!(build_preflight(dir.path(), &cfg, &PreflightRequest::default()).is_err());
        assert!(
            build_preflight(
                dir.path(),
                &cfg,
                &PreflightRequest {
                    targets: vec!["src/domain/money.ts".into()],
                    base: None,
                    staged: true,
                }
            )
            .is_err()
        );
    }

    // SPEC: R6
    #[test]
    fn preflight_scales_linearly_on_graph_size_and_target_path_length() {
        let dir_small = tempfile::tempdir().unwrap();
        let dir_large = tempfile::tempdir().unwrap();
        let cfg_small = setup_nm_preflight_repo(dir_small.path(), 8, 4);
        let cfg_large = setup_nm_preflight_repo(dir_large.path(), 16, 4);
        let req = PreflightRequest {
            targets: vec!["src/domain/d_0.ts".into()],
            base: None,
            staged: false,
        };
        let (nm_small, nm_large) = fastest_pair(
            3,
            || {
                let r = build_preflight(dir_small.path(), &cfg_small, &req).unwrap();
                std::hint::black_box(r.impact.items.len());
            },
            || {
                let r = build_preflight(dir_large.path(), &cfg_large, &req).unwrap();
                std::hint::black_box(r.impact.items.len());
            },
        );
        assert!(nm_small >= MIN_SMALL_SECS, "N*M small={nm_small}s");
        let nm_ratio = nm_large / nm_small;
        assert!(
            nm_ratio < 3.5,
            "preflight N*M scaling ratio={nm_ratio:.2} >= 3.5 (small={nm_small:.4}s, large={nm_large:.4}s)"
        );

        let dir_l1 = tempfile::tempdir().unwrap();
        let dir_l2 = tempfile::tempdir().unwrap();
        let p1 = format!("src/{}/entry.ts", "q".repeat(120));
        let p2 = format!("src/{}/entry.ts", "q".repeat(240));
        write_file(dir_l1.path(), &p1, "export const x = 1;\n");
        write_file(dir_l2.path(), &p2, "export const x = 1;\n");
        let cfg = ts_config(vec![]);
        let r1 = PreflightRequest {
            targets: vec![p1],
            base: None,
            staged: false,
        };
        let r2 = PreflightRequest {
            targets: vec![p2],
            base: None,
            staged: false,
        };
        let (l_small, l_large) = fastest_pair(
            3,
            || {
                let r = build_preflight(dir_l1.path(), &cfg, &r1).unwrap();
                std::hint::black_box(r.scope.targets.len());
            },
            || {
                let r = build_preflight(dir_l2.path(), &cfg, &r2).unwrap();
                std::hint::black_box(r.scope.targets.len());
            },
        );
        assert!(l_small >= MIN_SMALL_SECS, "L small={l_small}s");
        let l_ratio = l_large / l_small;
        assert!(
            l_ratio < 3.5,
            "preflight path-length scaling ratio={l_ratio:.2} >= 3.5 (small={l_small:.4}s, large={l_large:.4}s)"
        );
    }
}
