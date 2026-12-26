//! Security regression tests for bounded advisory emission in
//! `quality_goals_sources` (per-field UTF-8 byte caps and total byte budget).
//!
//! Imports target sibling submodules directly (never `crate::*` re-exports from
//! `lib.rs`) to avoid closing a file cycle under `deny_cycles = "file"`.

use serde_json::json;
use std::fs;
use std::path::Path;

use svelo_core::{
    ArchitectureGoal, Config, EvidenceSource, GoalAdvisory, GoalKpi, GoalStatus, GraphBuilder,
    QualityAttribute, QualitySubAttribute,
};

use crate::quality_goals::quality_goal_assessment;
use crate::quality_goals_sources::read_source;

const EXPECTED_FIELD_CAP: usize = 256;
const EXPECTED_TOTAL_CAP: usize = 2 * 1024 * 1024;

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn contracts_snapshot_json(provider: &str, breaking_count: usize) -> String {
    let changes: Vec<_> = (0..breaking_count)
        .map(|i| {
            json!({
                "operation": format!("GET /items/{i}"),
                "kind": "operation_removed",
                "severity": "breaking",
                "message": "",
                "consumers": []
            })
        })
        .collect();
    let doc = json!({
        "schema_version": 1,
        "status": "ready",
        "contracts": [{
            "provider": provider,
            "mapped_service": false,
            "source_path": "api.json",
            "source_sha256": "0".repeat(64),
            "source_status": "unchanged_since_import",
            "openapi": "3.1.0",
            "imported_at_unix": 1,
            "operations": [],
            "usages": [],
            "usage_path": null,
            "usage_sha256": null,
            "usage_status": "not_imported",
            "configured_callers": [],
            "comparison_status": "compared",
            "previous_imported_at_unix": 1,
            "changes": changes,
            "diagnostics": []
        }],
        "diagnostics": [],
        "limitations": []
    });
    doc.to_string()
}

fn quality_snapshot_json(tool: &str, rule_id: &str, path: &str, count: usize) -> String {
    let findings: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "id": format!("{i:064x}"),
                "tool": tool,
                "rule_id": rule_id,
                "level": "error",
                "message": "m",
                "path": path,
                "node": null,
                "line": 1,
                "column": 1,
                "source_sha256": null,
                "status": "unmapped",
                "help_uri": null,
                "suppressed": false
            })
        })
        .collect();
    let doc = json!({
        "schema_version": 1,
        "status": "ready",
        "report_path": "report.sarif",
        "imported_at_unix": 1,
        "tools": [tool],
        "findings": findings,
        "diagnostics": []
    });
    doc.to_string()
}

fn advisory_total_bytes(advisories: &[GoalAdvisory]) -> usize {
    advisories
        .iter()
        .map(|a| a.id.len() + a.package.len() + a.severity.len())
        .sum()
}

fn kpi_val(kpis: &[GoalKpi], name: &str) -> Option<f64> {
    kpis.iter().find(|k| k.name == name).map(|k| k.value)
}

#[test]
fn api_contracts_caps_per_field_utf8_and_total_advisory_budget_with_exact_kpis() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 200 * 3-byte UTF-8 '€' = 600 bytes: byte 256 falls inside a multi-byte char.
    let provider = "€".repeat(200);
    let breaking_count = 5_000;
    write_file(
        dir.path(),
        ".svelo/contracts.json",
        &contracts_snapshot_json(&provider, breaking_count),
    );
    let mut cfg = Config::default();
    cfg.architecture.goals.push(ArchitectureGoal {
        name: "Compat".into(),
        attribute: Some(QualityAttribute::Compatibility),
        sub_attribute: Some(QualitySubAttribute::Interoperability),
        ..ArchitectureGoal::default()
    });
    let graph = GraphBuilder::new().build(dir.path().to_string_lossy().into_owned());

    let (status, kpis, advisories) =
        read_source(EvidenceSource::ApiContracts, dir.path(), &cfg, &graph)
            .expect("ApiContracts snapshot");
    assert!(matches!(status.as_str(), "ready" | "partial" | "stale"));
    assert_eq!(
        kpi_val(&kpis, "breaking_changes"),
        Some(breaking_count as f64)
    );
    assert!(!advisories.is_empty());
    assert!(
        advisories.len() < breaking_count,
        "total byte budget must bound emitted advisories (got {})",
        advisories.len()
    );
    for adv in &advisories {
        assert!(
            adv.id.len() <= EXPECTED_FIELD_CAP,
            "id len {} > {}",
            adv.id.len(),
            EXPECTED_FIELD_CAP
        );
        assert!(
            adv.package.len() <= EXPECTED_FIELD_CAP,
            "package len {} > {}",
            adv.package.len(),
            EXPECTED_FIELD_CAP
        );
        assert!(adv.severity.len() <= EXPECTED_FIELD_CAP);
        assert!(adv.id.starts_with("openapi:€"));
        assert!(adv.package.starts_with('€'));
    }
    let total_bytes = advisory_total_bytes(&advisories);
    assert!(
        total_bytes <= EXPECTED_TOTAL_CAP,
        "total advisory bytes {total_bytes} > {EXPECTED_TOTAL_CAP}"
    );

    let out = quality_goal_assessment(dir.path(), &cfg, &graph, &[], None).remove(0);
    assert_eq!(out.status, GoalStatus::Findings);
    assert_eq!(
        kpi_val(&out.kpis, "api_contracts.breaking_changes"),
        Some(breaking_count as f64)
    );
    assert_eq!(out.findings.len(), advisories.len());
    assert!(out.findings.iter().all(|f| f.len() <= EXPECTED_FIELD_CAP));
}

#[test]
fn api_contracts_blocks_large_provider_times_changes_heap_amplification() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 64 KiB provider * 200 breaking changes = ~25.6 MiB if duplicated unbounded.
    let provider = format!("svc-{}-{}", "ä".repeat(150), "p".repeat(64 * 1024));
    let breaking_count = 200;
    write_file(
        dir.path(),
        ".svelo/contracts.json",
        &contracts_snapshot_json(&provider, breaking_count),
    );
    let cfg = Config::default();
    let graph = GraphBuilder::new().build(dir.path().to_string_lossy().into_owned());

    let (_status, kpis, advisories) =
        read_source(EvidenceSource::ApiContracts, dir.path(), &cfg, &graph)
            .expect("ApiContracts snapshot");
    assert_eq!(
        kpi_val(&kpis, "breaking_changes"),
        Some(breaking_count as f64)
    );
    assert_eq!(advisories.len(), breaking_count);
    for adv in &advisories {
        assert!(adv.id.len() <= EXPECTED_FIELD_CAP);
        assert!(adv.package.len() <= EXPECTED_FIELD_CAP);
    }
    let total_bytes = advisory_total_bytes(&advisories);
    let max_expected = breaking_count * (EXPECTED_FIELD_CAP * 2 + 16);
    assert!(
        total_bytes <= max_expected,
        "amplified advisory bytes {total_bytes} > {max_expected}"
    );
}

#[test]
fn quality_sarif_enforces_per_field_utf8_and_total_advisory_byte_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = format!("tool-{}", "€".repeat(120));
    let rule_id = format!("rule-{}", "ä".repeat(120));
    let path = format!("src/{}/a.rs", "x".repeat(320));
    let active_count = 5_000;
    write_file(
        dir.path(),
        ".svelo/quality.json",
        &quality_snapshot_json(&tool, &rule_id, &path, active_count),
    );
    let cfg = Config::default();
    let graph = GraphBuilder::new().build(dir.path().to_string_lossy().into_owned());

    let (status, kpis, advisories) =
        read_source(EvidenceSource::QualitySarif, dir.path(), &cfg, &graph)
            .expect("QualitySarif snapshot");
    assert!(matches!(status.as_str(), "ready" | "partial" | "stale"));
    assert_eq!(kpi_val(&kpis, "active_findings"), Some(active_count as f64));
    assert!(!advisories.is_empty());
    assert!(
        advisories.len() < active_count,
        "total byte budget must bound SARIF advisories (got {})",
        advisories.len()
    );
    for adv in &advisories {
        assert!(adv.id.len() <= EXPECTED_FIELD_CAP);
        assert!(adv.package.len() <= EXPECTED_FIELD_CAP);
        assert!(adv.severity.len() <= EXPECTED_FIELD_CAP);
    }
    assert!(advisory_total_bytes(&advisories) <= EXPECTED_TOTAL_CAP);
}
