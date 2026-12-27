use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use svelo_core::{
    ArchitectureGoal, Config, EvidenceSource, GitEvidence, GitStatus, Graph, GraphBuilder,
    HotspotArchetype, HotspotThresholdsConfig, ModuleMetrics, QualityAttribute,
    QualitySubAttribute, ReviewSources, SourceEvidence,
};
use svelo_semantic::analyze_calls;
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::config::LoadedConfig;
use crate::effective::analyze_effective;
use crate::hotspot_profiles::{analyze_hotspot_profiles, analyze_hotspot_profiles_with_graph};
use crate::knowledge_metrics::{Contributor, KnowledgeMetric, KnowledgeReport};
use crate::pipeline::{Level, build_graph_named, walk_files};
use crate::quality_goals::quality_goal_assessment;
use crate::review_sources::{collect_review_sources, git_query};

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

fn commit_as(root: &Path, email: &str, name: &str, unix_ts: i64, msg: &str) {
    git(root, &["add", "--all"]);
    let date = format!("{unix_ts} +0000");
    let out = Command::new("git")
        .current_dir(root)
        .args(["commit", "--quiet", "-m", msg])
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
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

fn complex_rust_body(tag: usize) -> String {
    let mut out = format!("// revision {tag}\npub fn evaluate(x: i32, y: i32) -> i32 {{\n");
    out.push_str("    let mut acc = 0;\n");
    for i in 0..8 {
        out.push_str(&format!(
            "    if x > {i} {{\n        if y > {i} {{\n            for k in 0..3 {{\n                if k == 1 && x != y {{\n                    acc += {i};\n                }}\n            }}\n        }}\n    }}\n"
        ));
    }
    out.push_str("    acc\n}\n");
    out
}

fn large_cyclic_rust(other: &str, tag: usize) -> String {
    let mut out = format!("// revision {tag}\nuse crate::{other}::ping;\n");
    out.push_str("pub fn ping(n: i32) -> i32 {\n    if n > 0 { ping(n - 1) } else { 0 }\n}\n");
    for i in 0..65 {
        out.push_str(&format!("pub fn pad_{i}() -> i32 {{ {i} }}\n"));
    }
    out
}

#[test]
fn review_sources_collects_git_activity_span_and_keeps_untouched_none() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let day = 86_400i64;
    let base = 1_735_689_600i64; // 2025-01-01T00:00:00Z

    write(dir.path(), "src/chronic.rs", "pub fn c() -> i32 { 1 }\n");
    commit_as(
        dir.path(),
        "alice@example.invalid",
        "Alice",
        base,
        "chronic 1",
    );
    write(dir.path(), "src/chronic.rs", "pub fn c() -> i32 { 2 }\n");
    commit_as(
        dir.path(),
        "alice@example.invalid",
        "Alice",
        base + 110 * day,
        "chronic 2",
    );

    write(dir.path(), "src/recent.rs", "pub fn r() -> i32 { 1 }\n");
    commit_as(
        dir.path(),
        "alice@example.invalid",
        "Alice",
        base + 110 * day,
        "recent 1",
    );
    write(dir.path(), "src/recent.rs", "pub fn r() -> i32 { 2 }\n");
    commit_as(
        dir.path(),
        "alice@example.invalid",
        "Alice",
        base + 110 * day + 3600,
        "recent 2",
    );

    write(dir.path(), "src/untracked.rs", "pub fn u() -> i32 { 1 }\n");

    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];
    let files = walk_files(dir.path(), &config).unwrap();
    let (graph, names, _) = build_graph_named(dir.path(), &files, &config).unwrap();
    let sources =
        collect_review_sources(dir.path(), &config, (&graph, &names), "2024-01-01").unwrap();
    assert_eq!(sources.git.status, GitStatus::Available);

    let by_path = |p: &str| {
        sources
            .files
            .iter()
            .find(|f| f.path.as_deref() == Some(p))
            .unwrap()
    };
    let chronic = by_path("src/chronic.rs");
    assert_eq!(chronic.first_commit_ts, Some(base));
    assert_eq!(chronic.last_commit_ts, Some(base + 110 * day));
    assert_eq!(chronic.active_days, Some(110));

    let recent = by_path("src/recent.rs");
    assert_eq!(recent.first_commit_ts, Some(base + 110 * day));
    assert_eq!(recent.last_commit_ts, Some(base + 110 * day + 3600));
    assert_eq!(recent.active_days, Some(0));

    let untracked = by_path("src/untracked.rs");
    assert_eq!(untracked.changes, Some(0));
    assert_eq!(untracked.first_commit_ts, None);
    assert_eq!(untracked.last_commit_ts, None);
    assert_eq!(untracked.active_days, None);
    let json = serde_json::to_string(untracked).unwrap();
    assert!(!json.contains("first_commit_ts"));
    assert!(!json.contains("last_commit_ts"));
    assert!(!json.contains("active_days"));
}

#[test]
fn review_sources_shallow_repo_keeps_activity_span_none() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let base = 1_735_689_600i64;
    write(dir.path(), "src/a.rs", "pub fn a() -> i32 { 1 }\n");
    commit_as(dir.path(), "alice@example.invalid", "Alice", base, "c1");
    write(dir.path(), "src/a.rs", "pub fn a() -> i32 { 2 }\n");
    commit_as(
        dir.path(),
        "alice@example.invalid",
        "Alice",
        base + 100 * 86_400,
        "c2",
    );

    let head = git_query(dir.path(), &["rev-parse", "HEAD"]).unwrap();
    fs::write(dir.path().join(".git/shallow"), head).unwrap();

    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];
    let files = walk_files(dir.path(), &config).unwrap();
    let (graph, names, _) = build_graph_named(dir.path(), &files, &config).unwrap();
    let sources =
        collect_review_sources(dir.path(), &config, (&graph, &names), "2024-01-01").unwrap();
    assert!(sources.git.shallow);
    assert_eq!(sources.files[0].changes, Some(1));
    assert_eq!(sources.files[0].first_commit_ts, None);
    assert_eq!(sources.files[0].last_commit_ts, None);
    assert_eq!(sources.files[0].active_days, None);
}

#[test]
fn analyze_hotspot_profiles_end_to_end_distinguishes_archetypes() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        dir.path(),
        "src/lib.rs",
        "pub mod chronic_solo;\npub mod shared_complex;\npub mod unstable_a;\npub mod unstable_b;\npub mod clean;\n",
    );
    write(dir.path(), "src/clean.rs", "pub fn ok() -> i32 { 1 }\n");

    let day = 86_400i64;
    let base = 1_735_689_600i64;
    let authors = [
        ("alice@example.invalid", "Alice"),
        ("bob@example.invalid", "Bob"),
        ("carol@example.invalid", "Carol"),
    ];

    for i in 0..12 {
        write(dir.path(), "src/chronic_solo.rs", &complex_rust_body(i));
        commit_as(
            dir.path(),
            "alice@example.invalid",
            "Alice",
            base + (i as i64) * 11 * day,
            &format!("solo {i}"),
        );
    }
    for i in 0..12 {
        let (email, name) = authors[i % 3];
        write(dir.path(), "src/shared_complex.rs", &complex_rust_body(i));
        write(
            dir.path(),
            "src/unstable_a.rs",
            &large_cyclic_rust("unstable_b", i),
        );
        write(
            dir.path(),
            "src/unstable_b.rs",
            &large_cyclic_rust("unstable_a", i),
        );
        commit_as(
            dir.path(),
            email,
            name,
            base + 120 * day + (i as i64) * 3600,
            &format!("team {i}"),
        );
    }

    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];
    config.review.git_since = "2024-01-01".into();
    config.review.hotspot_thresholds = Some(HotspotThresholdsConfig {
        min_lines: 60,
        ..HotspotThresholdsConfig::default()
    });

    let calls = analyze_calls(dir.path(), &config);
    let report = analyze_hotspot_profiles(dir.path(), &config, Some(&calls)).unwrap();
    assert!(report.unmeasured_dimensions.is_empty());

    let solo = report
        .profiles
        .iter()
        .find(|p| p.node == "chronic_solo.rs")
        .expect("chronic_solo profile");
    assert_eq!(solo.dimensions.bus_factor_50, Some(1));
    assert_eq!(solo.dimensions.active_days, Some(121));
    assert_eq!(solo.dimensions.churn, Some(12));
    assert!(solo.dimensions.complexity.unwrap_or(0.0) >= 25.0);
    assert!(solo.archetypes.contains(&HotspotArchetype::BusFactorRisk));
    assert!(solo.archetypes.contains(&HotspotArchetype::ChronicHotspot));

    let shared = report
        .profiles
        .iter()
        .find(|p| p.node == "shared_complex.rs");
    if let Some(shared) = shared {
        assert_eq!(shared.dimensions.bus_factor_50, Some(2));
        assert!(!shared.archetypes.contains(&HotspotArchetype::BusFactorRisk));
        assert!(
            !shared
                .archetypes
                .contains(&HotspotArchetype::ChronicHotspot)
        );
    }

    let unstable = report
        .profiles
        .iter()
        .find(|p| p.node == "unstable_a.rs")
        .expect("unstable_a profile");
    assert!(
        unstable
            .archetypes
            .contains(&HotspotArchetype::UnstableModule)
    );
    assert!(report.profiles.iter().all(|p| p.node != "clean.rs"));

    // Opt-in/lazy: calling without CallAnalysis leaves complexity honestly unmeasured.
    let no_calls = analyze_hotspot_profiles(dir.path(), &config, None).unwrap();
    assert!(
        no_calls
            .unmeasured_dimensions
            .contains(&"complexity".to_string())
    );
    assert!(no_calls.profiles.iter().all(|p| {
        !p.archetypes.contains(&HotspotArchetype::BusFactorRisk)
            && !p.archetypes.contains(&HotspotArchetype::ChronicHotspot)
    }));
    assert!(no_calls.profiles.iter().any(|p| {
        p.node == "unstable_a.rs" && p.archetypes.contains(&HotspotArchetype::UnstableModule)
    }));
}

#[test]
fn analyze_hotspot_profiles_without_git_reports_unmeasured_git_dimensions() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"nogit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(dir.path(), "src/lib.rs", &complex_rust_body(0));
    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];
    let calls = analyze_calls(dir.path(), &config);
    let report = analyze_hotspot_profiles(dir.path(), &config, Some(&calls)).unwrap();
    for dim in ["active_days", "bus_factor_50", "churn"] {
        assert!(
            report.unmeasured_dimensions.contains(&dim.to_string()),
            "missing {dim} in {:?}",
            report.unmeasured_dimensions
        );
    }
    assert!(report.profiles.iter().all(|p| p.archetypes.is_empty()));
    assert!(
        !has_single_author_note(&report.limitations),
        "no-git repo must not emit single-author note: {:?}",
        report.limitations
    );
}

fn has_single_author_note(limitations: &[String]) -> bool {
    limitations.iter().any(|l| {
        let lower = l.to_lowercase();
        (lower.contains("single-author")
            || lower.contains("single author")
            || lower.contains("solo"))
            && (lower.contains("bus_factor")
                || lower.contains("bus-factor")
                || lower.contains("bus factor"))
    })
}

fn make_scaling_fixture(
    files: usize,
    authors_per_file: usize,
    author_len: usize,
) -> (
    Graph,
    ReviewSources,
    KnowledgeReport,
    BTreeMap<String, ModuleMetrics>,
) {
    let mut builder = GraphBuilder::new();
    let mut source_files = Vec::with_capacity(files);
    let mut km_files = Vec::with_capacity(files);
    let mut metrics = BTreeMap::new();
    let pad = "x".repeat(author_len);
    for f in 0..files {
        let name = format!("m_{f:04}.rs");
        let id = builder.ensure_path(&name, Some("rust"));
        source_files.push(SourceEvidence {
            node_id: id,
            path: Some(format!("src/{name}")),
            lines: Some(120),
            changes: Some(3),
            first_commit_ts: Some(1_700_000_000),
            last_commit_ts: Some(1_700_086_400),
            active_days: Some(1),
        });
        let authors: Vec<Contributor> = (0..authors_per_file)
            .map(|a| Contributor {
                author: format!("a{a:03}_{pad}@example.invalid"),
                touches: 1,
            })
            .collect();
        km_files.push(KnowledgeMetric {
            node: name.clone(),
            touches: authors_per_file as u64,
            contributors: authors_per_file,
            top_share: Some(1.0 / authors_per_file.max(1) as f64),
            bus_factor_50: Some(1),
            authors,
            status: "ready".into(),
        });
        metrics.insert(
            name,
            ModuleMetrics {
                fan_in: 1,
                fan_out: 1,
                instability: 0.5,
                in_cycle: false,
            },
        );
    }
    let graph = builder.build("/tmp/scaling".into());
    let sources = ReviewSources {
        files: source_files,
        git: GitEvidence {
            status: GitStatus::Available,
            since: "180.days".into(),
            shallow: false,
            truncated: false,
            scanned_commits: files as u32,
            message: None,
        },
        mapped_files: files as u32,
        total_files: files as u32,
    };
    let knowledge = KnowledgeReport {
        definition: "git-touch-concentration/v1".into(),
        status: "ready".into(),
        since: "180.days".into(),
        commits: files,
        files: km_files,
        packages: Vec::new(),
        diagnostics: Vec::new(),
    };
    (graph, sources, knowledge, metrics)
}

#[test]
fn analyze_hotspot_profiles_single_author_suppresses_bus_factor_until_second_author_commits() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"solo_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        dir.path(),
        "src/lib.rs",
        "pub mod chronic_solo;\npub mod other;\n",
    );
    write(dir.path(), "src/other.rs", "pub fn helper() -> i32 { 1 }\n");

    let day = 86_400i64;
    let base = 1_735_689_600i64;
    for i in 0..12 {
        write(dir.path(), "src/chronic_solo.rs", &complex_rust_body(i));
        commit_as(
            dir.path(),
            "alice@example.invalid",
            "Alice",
            base + (i as i64) * 11 * day,
            &format!("alice {i}"),
        );
    }

    let mut config = Config::default();
    config.project.source_roots = vec!["src".into()];
    config.review.git_since = "2024-01-01".into();
    let calls = analyze_calls(dir.path(), &config);

    let solo_report = analyze_hotspot_profiles(dir.path(), &config, Some(&calls)).unwrap();
    assert!(
        has_single_author_note(&solo_report.limitations),
        "expected single-author limitation: {:?}",
        solo_report.limitations
    );
    let solo = solo_report
        .profiles
        .iter()
        .find(|p| p.node == "chronic_solo.rs")
        .expect("chronic_solo profile in single-author repo");
    assert_eq!(solo.dimensions.bus_factor_50, Some(1));
    assert!(!solo.archetypes.contains(&HotspotArchetype::BusFactorRisk));
    assert!(solo.archetypes.contains(&HotspotArchetype::ChronicHotspot));

    // Disjoint second author touches only `other.rs`: every individual file still has
    // contributors == 1, yet repo-level contributors across `knowledge.files` is now 2.
    write(dir.path(), "src/other.rs", "pub fn helper() -> i32 { 2 }\n");
    commit_as(
        dir.path(),
        "bob@example.invalid",
        "Bob",
        base + 125 * day,
        "bob disjoint file",
    );

    let multi_report = analyze_hotspot_profiles(dir.path(), &config, Some(&calls)).unwrap();
    assert!(
        !has_single_author_note(&multi_report.limitations),
        "unexpected single-author limitation in 2-author repo: {:?}",
        multi_report.limitations
    );
    let multi = multi_report
        .profiles
        .iter()
        .find(|p| p.node == "chronic_solo.rs")
        .expect("chronic_solo profile in multi-author repo");
    assert_eq!(multi.dimensions.bus_factor_50, Some(1));
    assert!(multi.archetypes.contains(&HotspotArchetype::BusFactorRisk));
    assert!(multi.archetypes.contains(&HotspotArchetype::ChronicHotspot));
    assert!(
        (multi.score - solo.score - 15.0).abs() < 1e-6,
        "expected exact +15.0 bus_factor_points delta: solo={}, multi={}",
        solo.score,
        multi.score
    );
}

#[test]
fn quality_goals_single_author_repo_suppresses_bus_factor_kpi_and_advisory() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"solo_qg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        dir.path(),
        "src/lib.rs",
        "pub mod solo;\npub mod ua;\npub mod ub;\n",
    );
    let day = 86_400i64;
    let base = 1_735_689_600i64;
    for i in 0..12 {
        write(dir.path(), "src/solo.rs", &complex_rust_body(i));
        write(dir.path(), "src/ua.rs", &large_cyclic_rust("ub", i));
        write(dir.path(), "src/ub.rs", &large_cyclic_rust("ua", i));
        commit_as(
            dir.path(),
            "alice@example.invalid",
            "Alice",
            base + (i as i64) * 11 * day,
            &format!("alice {i}"),
        );
    }

    let mut cfg = Config::default();
    cfg.project.source_roots = vec!["src".into()];
    cfg.review.git_since = "2024-01-01".into();
    cfg.review.hotspot_thresholds = Some(HotspotThresholdsConfig {
        min_lines: 60,
        ..HotspotThresholdsConfig::default()
    });
    cfg.architecture.goals.push(ArchitectureGoal {
        name: "Solo Hotspots".into(),
        attribute: Some(QualityAttribute::Maintainability),
        sub_attribute: Some(QualitySubAttribute::Modifiability),
        ..ArchitectureGoal::default()
    });
    let loaded = LoadedConfig {
        config: cfg.clone(),
        sources: Default::default(),
    };
    let (graph, _) = analyze_effective(dir.path(), &loaded, Level::Module).unwrap();
    let out = quality_goal_assessment(dir.path(), &cfg, &graph, &[], None).remove(0);

    assert!(
        out.evidence_sources
            .iter()
            .any(|s| s.source == EvidenceSource::HotspotProfiles && s.present)
    );
    let kpi = |name: &str| out.kpis.iter().find(|k| k.name == name).map(|k| k.value);
    assert_eq!(kpi("hotspot_profiles.bus_factor_1_hotspots"), Some(0.0));
    assert_eq!(kpi("hotspot_profiles.bus_factor_risk"), Some(0.0));
    assert!(
        !out.findings
            .iter()
            .any(|f| f.starts_with("hotspot:bus_factor_risk")),
        "unexpected bus_factor_risk finding: {:?}",
        out.findings
    );
    assert!(kpi("hotspot_profiles.chronic_hotspot").is_some_and(|v| v >= 1.0));
    assert!(kpi("hotspot_profiles.unstable_module").is_some_and(|v| v >= 1.0));

    let calls = analyze_calls(dir.path(), &cfg);
    let report = analyze_hotspot_profiles(dir.path(), &cfg, Some(&calls)).unwrap();
    assert!(has_single_author_note(&report.limitations));
}

#[test]
fn analyze_hotspot_profiles_with_graph_scales_linearly_over_files_authors_and_name_len() {
    let thresholds = HotspotThresholdsConfig::default();
    let (gs, ss, ks, ms) = make_scaling_fixture(400, 12, 32);
    let (gl, sl, kl, ml) = make_scaling_fixture(800, 12, 32);
    let (t_small, t_large) = fastest_pair(
        3,
        || {
            for _ in 0..8 {
                let r = analyze_hotspot_profiles_with_graph(&gs, &ss, &ks, &ms, None, &thresholds);
                std::hint::black_box(r.limitations.len());
            }
        },
        || {
            for _ in 0..8 {
                let r = analyze_hotspot_profiles_with_graph(&gl, &sl, &kl, &ml, None, &thresholds);
                std::hint::black_box(r.limitations.len());
            }
        },
    );
    assert!(t_small >= MIN_SMALL_SECS, "N*M small {t_small}s");
    let nm_ratio = t_large / t_small;
    assert!(
        nm_ratio < 3.5,
        "N*M scaling ratio {nm_ratio:.2} (small {t_small:.4}s, large {t_large:.4}s)"
    );

    let (g1, s1, k1, m1) = make_scaling_fixture(250, 8, 512);
    let (g2, s2, k2, m2) = make_scaling_fixture(250, 8, 1024);
    let (l_small, l_large) = fastest_pair(
        3,
        || {
            for _ in 0..20 {
                let r = analyze_hotspot_profiles_with_graph(&g1, &s1, &k1, &m1, None, &thresholds);
                std::hint::black_box(r.limitations.len());
            }
        },
        || {
            for _ in 0..20 {
                let r = analyze_hotspot_profiles_with_graph(&g2, &s2, &k2, &m2, None, &thresholds);
                std::hint::black_box(r.limitations.len());
            }
        },
    );
    assert!(l_small >= MIN_SMALL_SECS, "L small {l_small}s");
    let l_ratio = l_large / l_small;
    assert!(
        l_ratio < 3.5,
        "author length scaling ratio {l_ratio:.2} (small {l_small:.4}s, large {l_large:.4}s)"
    );
}
