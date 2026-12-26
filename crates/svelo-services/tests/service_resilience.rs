use std::path::Path;

use svelo_core::{Excludes, ServiceTopology};
use svelo_services::service_resilience::ResilienceReport;

#[test]
fn crate_root_reexports_analyze_resilience() {
    let reexported: fn(&Path, &ServiceTopology, &Excludes) -> ResilienceReport =
        svelo_services::analyze_resilience;
    let dir = tempfile::tempdir().expect("tempdir");
    let excludes = Excludes::new(&[]).expect("empty excludes");
    let report = reexported(dir.path(), &ServiceTopology::default(), &excludes);
    assert!(report.findings.is_empty());
    assert_eq!(report.truncated_findings, 0);
}
