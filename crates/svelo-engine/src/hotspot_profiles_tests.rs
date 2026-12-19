use std::fs;
use std::path::Path;
use std::process::Command;

use svelo_core::{Config, GitStatus, HotspotArchetype, HotspotThresholdsConfig};
use svelo_semantic::analyze_calls;

use crate::hotspot_profiles::analyze_hotspot_profiles;
use crate::pipeline::{build_graph_named, walk_files};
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
}
