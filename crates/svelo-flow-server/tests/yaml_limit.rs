//! A YAML file over the flow limit is not read by the Oathkeeper reader (ticket 20).

use svelo_flow_server::ui_flow_go;
use svelo_test_support::test_clock;

fn site(deep: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let keys = "# authenticators authorizer match\n";
    let text = format!("{keys}x: {}{}\n", "[".repeat(deep), "]".repeat(deep));
    std::fs::write(dir.path().join("rules.yaml"), text).unwrap();
    // Linear padding keeps the run above the clock's noise once the deep file is skipped.
    for i in 0..4 {
        let pad = format!("{keys}x: 1\n{}", "# x\n".repeat(200_000));
        std::fs::write(dir.path().join(format!("pad{i}.yaml")), pad).unwrap();
    }
    std::fs::write(dir.path().join("go.mod"), "module m\n").unwrap();
    dir
}

#[test]
fn oathkeeper_yaml_over_the_flow_limit_is_a_note() {
    let flow = ui_flow_go::extract(site(10_001).path());
    assert!(
        flow.diagnostics.iter().any(|d| d.file == "rules.yaml"),
        "{:?}",
        flow.diagnostics
    );
}

#[test]
fn oathkeeper_yaml_over_the_flow_limit_costs_no_more_cpu_when_it_grows() {
    let (s_dir, l_dir) = (site(20_000), site(80_000));
    let (small, big) = test_clock::fastest_pair(
        3,
        || {
            ui_flow_go::extract(s_dir.path());
        },
        || {
            ui_flow_go::extract(l_dir.path());
        },
    );
    assert!(small >= 0.02, "small run too short: {small}");
    assert!(big / small < 8.0, "{small} -> {big}");
}
