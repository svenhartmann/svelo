//! Every YAML reader of the services analysis stops at the shared flow limit (ticket 20).
use super::support::*;
use svelo_engine::analyze_services;

#[test]
fn a_compose_file_over_the_flow_limit_is_a_diagnostic() {
    let dir = pg_site(&[]);
    let deep = format!("x: {}{}\n", "[".repeat(10_001), "]".repeat(10_001));
    put(dir.path(), "extra/compose.yaml", &deep);
    let report = analyze_services(dir.path()).unwrap();
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.file == "extra/compose.yaml"
                && d.message.contains("Invalid or unsupported YAML")),
        "{:?}",
        report.diagnostics
    );
}

fn services_site(deep: usize) -> tempfile::TempDir {
    let dir = pg_site(&[]);
    let text = format!("x: {}{}\n", "[".repeat(deep), "]".repeat(deep));
    for name in [
        "deploy.yaml",
        "compose.yaml",
        "src/main/resources/application.yml",
    ] {
        put(dir.path(), &format!("extra/{name}"), &text);
    }
    // Linear padding keeps the run above the clock's noise once the deep files are skipped.
    for i in 0..8 {
        put(
            dir.path(),
            &format!("pad{i}/compose.yaml"),
            &format!("x: 1\n{}", "# x\n".repeat(200_000)),
        );
    }
    dir
}

#[test]
fn yaml_over_the_flow_limit_costs_no_more_cpu_when_it_grows() {
    let (s_dir, l_dir) = (services_site(20_000), services_site(80_000));
    let (small, big) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            analyze_services(s_dir.path()).unwrap();
        },
        || {
            analyze_services(l_dir.path()).unwrap();
        },
    );
    assert!(small >= 0.02, "small run too short: {small}");
    assert!(big / small < 8.0, "{small} -> {big}");
}

/// Files under `test/` are skipped by the search index, so only the engine's own YAML readers
/// (Compose, Spring `application.yml`) see them: this pins the engine guards, not the search one.
fn engine_readers_site(deep: usize) -> tempfile::TempDir {
    let dir = pg_site(&[]);
    let text = format!("x: {}{}\n", "[".repeat(deep), "]".repeat(deep));
    for name in ["compose.yaml", "application.yml"] {
        put(dir.path(), &format!("extra/test/{name}"), &text);
    }
    for i in 0..2 {
        put(
            dir.path(),
            &format!("pad{i}/compose.yaml"),
            &format!("x: 1\n{}", "# x\n".repeat(200_000)),
        );
    }
    dir
}

#[test]
fn engine_readers_alone_cost_no_more_cpu_when_yaml_grows() {
    let (s_dir, l_dir) = (engine_readers_site(20_000), engine_readers_site(80_000));
    let (small, big) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            analyze_services(s_dir.path()).unwrap();
        },
        || {
            analyze_services(l_dir.path()).unwrap();
        },
    );
    assert!(small >= 0.02, "small run too short: {small}");
    assert!(big / small < 8.0, "{small} -> {big}");
}
