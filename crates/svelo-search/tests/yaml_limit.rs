//! A YAML definition file with more `[`/`{` bytes than the shared limit is not handed to libyaml,
//! whose cost on nested flow collections grows quadratically (ticket 20).
use std::path::Path;
use svelo_core::ServiceTopology;
use svelo_flow_common::support::Discovery;

use svelo_test_support::test_clock;

/// Prepare a definition file with `deep` nested `[`, plus `pad` bytes of comments.
fn yaml_fixture(deep: usize, pad: usize) -> (tempfile::TempDir, Discovery) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("elasticsearch")).unwrap();
    let text = format!(
        "mappings: {}{}\n{}",
        "[".repeat(deep),
        "]".repeat(deep),
        "# x\n".repeat(pad / 4)
    );
    std::fs::write(dir.path().join("elasticsearch/m.yaml"), text).unwrap();
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(dir.path(), &mut report).expect("discovery");
    (dir, discovery)
}

#[test]
fn a_definition_file_over_the_flow_limit_costs_linear_cpu() {
    let (s_dir, s_disc) = yaml_fixture(20_000, 2 << 20);
    let (l_dir, l_disc) = yaml_fixture(80_000, 8 << 20);
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    let check = |dir: &tempfile::TempDir, disc: &Discovery| {
        let mut out = ServiceTopology::default();
        svelo_search::analyze(dir.path(), disc, &read, &mut out);
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.file == "elasticsearch/m.yaml")
        );
    };
    let (small, big) =
        test_clock::fastest_pair(3, || check(&s_dir, &s_disc), || check(&l_dir, &l_disc));
    assert!(small >= 0.02, "small run too short: {small}");
    assert!(big / small < 8.0, "{small} -> {big}");
}
