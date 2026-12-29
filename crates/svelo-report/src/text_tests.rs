//! Unit, security, and scaling tests for structural KPI text rendering (R5).

use std::collections::BTreeMap;
use std::hint::black_box;

use svelo_core::{
    CorePeriphery, DecouplingLevel, Finding, FindingKind, HubLikeDependency, Report, ReviewKpis,
    Severity, Status, Summary, SystemPropagationCost,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::text::to_text;

fn base_report(kpis: ReviewKpis) -> Report {
    Report {
        semantic: None,
        review_kpis: Some(kpis),
        schema_version: 1,
        summary: Summary {
            nodes: 25,
            edges: 64,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 129,
            acd: 5.16,
            nccd: 1.0,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
    }
}

fn populated_kpis() -> ReviewKpis {
    ReviewKpis {
        system_propagation_cost: Some(SystemPropagationCost {
            ccd: 129,
            nodes: 25,
            pc: 129.0 / 625.0,
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: 0.84,
            independent_modules: 4,
            design_rule_nodes: 1,
            layers: 2,
            total_nodes: 5,
        }),
        core_periphery: Some(CorePeriphery {
            core: 4,
            shared: 6,
            control: 2,
            periphery: 7,
            isolated: 1,
            total: 20,
            core_share: 0.20,
            shared_share: 0.30,
            control_share: 0.10,
            periphery_share: 0.35,
            isolated_share: 0.05,
        }),
        hub_like_dependencies: vec![
            HubLikeDependency {
                module: "crates/hub-a".to_string(),
                fan_in: 5,
                fan_out: 4,
                total_degree: 9,
                balance_ratio: 0.8,
            },
            HubLikeDependency {
                module: "crates/hub-b".to_string(),
                fan_in: 3,
                fan_out: 4,
                total_degree: 7,
                balance_ratio: 0.75,
            },
        ],
        ..ReviewKpis::default()
    }
}

fn kpi_row_value(rendered: &str, name: &str) -> String {
    let prefix = format!("  {name:<22} ");
    let line = rendered
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing KPI row '{name}' in:\n{rendered}"));
    let rest = &line[prefix.len()..];
    let (value_col, tail) = rest
        .split_once("  delta ")
        .unwrap_or_else(|| panic!("malformed KPI row '{name}': {line}"));
    assert!(
        tail.contains("ampel -"),
        "expected default ampel '-' in row '{name}': {line}"
    );
    let trimmed = value_col.trim();
    assert!(
        trimmed.chars().count() <= 24,
        "KPI '{name}' value exceeds 24 chars ({}): '{trimmed}'",
        trimmed.chars().count()
    );
    trimmed.to_string()
}

#[test]
fn kpi_table_renders_structural_kpis_within_24_char_column() {
    // SPEC: R5
    let report = base_report(populated_kpis());
    let rendered = to_text(&report);
    assert_eq!(
        rendered,
        to_text(&report),
        "rendering must be deterministic"
    );

    assert_eq!(kpi_row_value(&rendered, "system_pc"), "20.6% (ccd 129/25)");
    assert_eq!(
        kpi_row_value(&rendered, "decoupling_level"),
        "0.84 (4 ind, 2L)"
    );
    assert_eq!(kpi_row_value(&rendered, "core_periphery"), "c20% s30% p50%");
    assert_eq!(kpi_row_value(&rendered, "hub_like_deps"), "2");
}

#[test]
fn kpi_table_renders_not_measured_when_structural_kpis_are_none() {
    // SPEC: R5
    let report = base_report(ReviewKpis::default());
    let rendered = to_text(&report);

    assert_eq!(kpi_row_value(&rendered, "system_pc"), "not measured");
    assert_eq!(kpi_row_value(&rendered, "decoupling_level"), "not measured");
    assert_eq!(kpi_row_value(&rendered, "core_periphery"), "not measured");
    assert_eq!(kpi_row_value(&rendered, "hub_like_deps"), "0");
}

#[test]
fn to_text_sanitizes_control_chars_from_hub_like_module_and_report() {
    // SPEC: R5
    let evil_module = "hub\x1b[31m\r\nFAKE_KPI_ROW\0\x07\x7f\u{9b}end";
    let mut kpis = populated_kpis();
    kpis.hub_like_dependencies = vec![HubLikeDependency {
        module: evil_module.to_string(),
        fan_in: 4,
        fan_out: 4,
        total_degree: 8,
        balance_ratio: 1.0,
    }];
    let mut report = base_report(kpis);
    report.findings.push(Finding {
        id: "hub-1".to_string(),
        kind: FindingKind::MetricThreshold,
        severity: Severity::Warning,
        nodes: vec![evil_module.to_string()],
        edge_count: 8,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
        message: Some(format!("hub module {evil_module}")),
        evidence: Vec::new(),
    });

    let rendered = to_text(&report);
    assert_eq!(kpi_row_value(&rendered, "hub_like_deps"), "1");
    assert!(
        !rendered.contains(['\x1b', '\r', '\0', '\x07', '\x7f', '\u{9b}']),
        "raw control chars leaked into text report:\n{rendered}"
    );
    let kpi_section = rendered
        .split("\n\n[hub-1]")
        .next()
        .expect("kpi section before finding");
    assert!(
        !kpi_section.contains("FAKE_KPI_ROW"),
        "HubLikeDependency.module must not inject rows into KPI table:\n{kpi_section}"
    );
    assert!(rendered.contains(r"\u{1b}[31m\u{d}"));
    assert!(rendered.contains(r"\u{0}\u{7}\u{7f}\u{9b}end"));
}

fn scaling_report(hub_count: usize, finding_count: usize, name_len: usize) -> Report {
    let pad = "m".repeat(name_len);
    let mut kpis = populated_kpis();
    kpis.hub_like_dependencies = (0..hub_count)
        .map(|i| HubLikeDependency {
            module: format!("crates/h{i:03}_{pad}"),
            fan_in: 4,
            fan_out: 4,
            total_degree: 8,
            balance_ratio: 1.0,
        })
        .collect();
    let mut report = base_report(kpis);
    report.findings = (0..finding_count)
        .map(|i| Finding {
            id: format!("f-{i:03}"),
            kind: FindingKind::MetricThreshold,
            severity: Severity::Warning,
            nodes: vec![format!("mod_{i:03}_{pad}")],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
            message: Some(format!("detail {pad}")),
            evidence: Vec::new(),
        })
        .collect();
    report
}

#[test]
fn to_text_with_structural_kpis_scales_linearly() {
    // SPEC: R5
    let small = scaling_report(50, 25, 64);
    let large = scaling_report(100, 50, 64);

    let sample = to_text(&small);
    assert_eq!(kpi_row_value(&sample, "hub_like_deps"), "50");
    assert_eq!(kpi_row_value(&sample, "system_pc"), "20.6% (ccd 129/25)");
    assert_eq!(
        kpi_row_value(&sample, "decoupling_level"),
        "0.84 (4 ind, 2L)"
    );
    assert_eq!(kpi_row_value(&sample, "core_periphery"), "c20% s30% p50%");

    let (t_small, t_large) = fastest_pair(
        3,
        || drop(black_box(to_text(&small))),
        || drop(black_box(to_text(&large))),
    );
    assert!(t_small >= MIN_SMALL_SECS, "small CPU {t_small}s");
    let ratio_n = t_large / t_small;
    assert!(
        ratio_n < 4.5,
        "2x items took {ratio_n:.2}x CPU ({t_small}s -> {t_large}s)"
    );

    let short_l = scaling_report(50, 10, 1_000);
    let long_l = scaling_report(50, 10, 2_000);
    let (l_small, l_large) = fastest_pair(
        3,
        || drop(black_box(to_text(&short_l))),
        || drop(black_box(to_text(&long_l))),
    );
    assert!(l_small >= MIN_SMALL_SECS, "short CPU {l_small}s");
    let ratio_l = l_large / l_small;
    assert!(
        ratio_l < 4.5,
        "2x string length took {ratio_l:.2}x CPU ({l_small}s -> {l_large}s)"
    );
}
