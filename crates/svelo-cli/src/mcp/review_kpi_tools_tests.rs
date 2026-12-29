//! Unit and pagination-budget tests for structural KPIs in MCP `review_kpis` (R5).

use std::collections::BTreeSet;

use serde_json::Value;
use svelo_engine::analysis::MAX_HUB_LIKE;
use svelo_engine::core::{
    CorePeriphery, DecouplingLevel, HubLikeDependency, ReviewKpis, SystemPropagationCost,
};

use super::review_kpi_tools::{ReviewKpiParams, kpi_value};
use super::tools::MAX_RESPONSE_BYTES;

fn structural_kpis() -> ReviewKpis {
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
            core: 2,
            shared: 3,
            control: 1,
            periphery: 4,
            isolated: 0,
            total: 10,
            core_share: 0.2,
            shared_share: 0.3,
            control_share: 0.1,
            periphery_share: 0.4,
            isolated_share: 0.0,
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

fn query_params(
    query: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> ReviewKpiParams {
    ReviewKpiParams {
        path: None,
        query: query.map(str::to_string),
        offset,
        limit,
        measure_zones: false,
        measure_search: false,
    }
}

#[test]
fn structural_kpis_expose_groups_ids_and_measured_map() {
    // SPEC: R5
    let kpis = structural_kpis();
    let reply = kpi_value(Some(&kpis), &ReviewKpiParams::default()).expect("kpi_value");
    assert_eq!(reply["status"], "measured");
    assert!(reply.to_string().len() <= MAX_RESPONSE_BYTES);

    for group in [
        "system_propagation_cost",
        "decoupling_level",
        "core_periphery",
        "hub_like_dependencies",
    ] {
        assert_eq!(
            reply["measured"][group], true,
            "expected measured[{group}] == true"
        );
    }
    assert_eq!(reply["counts"]["system_propagation_cost"], 1);
    assert_eq!(reply["counts"]["decoupling_level"], 1);
    assert_eq!(reply["counts"]["core_periphery"], 1);
    assert_eq!(reply["counts"]["hub_like_dependencies"], 2);

    let records = reply["records"].as_array().expect("records array");
    let find_one = |group: &str| -> &Value {
        records
            .iter()
            .find(|r| r["group"] == group)
            .unwrap_or_else(|| panic!("missing record for group {group}"))
    };
    assert_eq!(find_one("system_propagation_cost")["id"], "summary");
    assert_eq!(find_one("system_propagation_cost")["ccd"], 129);
    assert_eq!(find_one("decoupling_level")["id"], "summary");
    assert_eq!(find_one("decoupling_level")["independent_modules"], 4);
    assert_eq!(find_one("core_periphery")["id"], "summary");
    assert_eq!(find_one("core_periphery")["core"], 2);

    let hubs: Vec<&Value> = records
        .iter()
        .filter(|r| r["group"] == "hub_like_dependencies")
        .collect();
    assert_eq!(hubs.len(), 2);
    assert_eq!(
        (&hubs[0]["id"], &hubs[0]["total_degree"]),
        (&"crates/hub-a".into(), &9.into())
    );
    assert_eq!(
        (&hubs[1]["id"], &hubs[1]["total_degree"]),
        (&"crates/hub-b".into(), &7.into())
    );
}

#[test]
fn unmeasured_structural_kpis_mark_measured_map_and_emit_no_zeros() {
    // SPEC: R5
    let reply =
        kpi_value(Some(&ReviewKpis::default()), &ReviewKpiParams::default()).expect("kpi_value");
    assert_eq!(reply["status"], "measured");
    assert_eq!(reply["measured"]["system_propagation_cost"], false);
    assert_eq!(reply["measured"]["decoupling_level"], false);
    assert_eq!(reply["measured"]["core_periphery"], false);
    assert_eq!(reply["measured"]["hub_like_dependencies"], true);
    assert_eq!(reply["total"], 0);
    assert!(reply["records"].as_array().expect("records").is_empty());
}

#[test]
fn query_filters_structural_kpis_case_insensitively() {
    // SPEC: R5
    let kpis = structural_kpis();

    for (query, expected_group, expected_id) in [
        (
            "SYSTEM_PROPAGATION_COST",
            "system_propagation_cost",
            "summary",
        ),
        ("DECOUPLING_LEVEL", "decoupling_level", "summary"),
        ("CORE_PERIPHERY", "core_periphery", "summary"),
        ("HUB-B", "hub_like_dependencies", "crates/hub-b"),
    ] {
        let reply =
            kpi_value(Some(&kpis), &query_params(Some(query), None, None)).expect("filtered");
        assert_eq!(reply["total"], 1, "query {query}: {reply}");
        assert_eq!(reply["records"][0]["group"], expected_group);
        assert_eq!(reply["records"][0]["id"], expected_id);
        assert_eq!(reply["counts"]["hub_like_dependencies"], 2);
    }
}

#[test]
fn max_hub_like_entries_paginate_within_four_kib_budget() {
    // SPEC: R5
    let mut kpis = structural_kpis();
    kpis.hub_like_dependencies = (0..MAX_HUB_LIKE)
        .map(|i| HubLikeDependency {
            module: format!("crates/service-{i:03}/hub"),
            fan_in: 10 + (i as u32 % 5),
            fan_out: 8 + (i as u32 % 4),
            total_degree: 18 + (i as u32 % 5) + (i as u32 % 4),
            balance_ratio: 0.8,
        })
        .collect();

    let mut offset = 0usize;
    let mut pages = 0usize;
    let mut hub_ids = BTreeSet::new();
    loop {
        let page = kpi_value(Some(&kpis), &query_params(None, Some(offset), Some(200)))
            .expect("paginated page");
        let serialized = page.to_string();
        assert!(
            serialized.len() <= MAX_RESPONSE_BYTES,
            "page {pages} exceeded 4 KiB budget: {} bytes",
            serialized.len()
        );
        assert_eq!(page["counts"]["hub_like_dependencies"], MAX_HUB_LIKE);
        assert!(page["returned"].as_u64().expect("returned") > 0);
        for row in page["records"].as_array().expect("records") {
            if row["group"] == "hub_like_dependencies" {
                let id = row["id"].as_str().expect("hub id").to_string();
                assert!(hub_ids.insert(id), "duplicate hub id across pages");
            }
        }
        pages += 1;
        if let Some(next) = page["next_offset"].as_u64() {
            assert!(next as usize > offset);
            offset = next as usize;
        } else {
            break;
        }
    }
    assert!(pages > 1, "100 hub records must span multiple 4 KiB pages");
    assert_eq!(hub_ids.len(), MAX_HUB_LIKE);
}

#[test]
fn oversized_hub_like_entry_omits_within_four_kib_budget() {
    // SPEC: R5
    let mut huge = ReviewKpis::default();
    huge.hub_like_dependencies.push(HubLikeDependency {
        module: "m".repeat(5_000),
        fan_in: 5,
        fan_out: 5,
        total_degree: 10,
        balance_ratio: 1.0,
    });
    let omitted = kpi_value(Some(&huge), &query_params(None, None, Some(1))).expect("omitted");
    assert!(omitted.to_string().len() <= MAX_RESPONSE_BYTES);
    assert_eq!(omitted["records"][0]["omitted"], true);
    assert_eq!(omitted["records"][0]["group"], "hub_like_dependencies");
}

#[test]
fn repeated_oversized_hub_like_entries_stay_within_four_kib_budget() {
    // SPEC: R5
    let kpis = ReviewKpis {
        hub_like_dependencies: (0..MAX_HUB_LIKE)
            .map(|i| HubLikeDependency {
                module: format!("crates/hub-{i:03}/{}", "m".repeat(1_500)),
                fan_in: 5,
                fan_out: 5,
                total_degree: 10,
                balance_ratio: 1.0,
            })
            .collect(),
        ..ReviewKpis::default()
    };

    for limit in [Some(200), None] {
        let page =
            kpi_value(Some(&kpis), &query_params(None, Some(0), limit)).expect("oversized page");
        let bytes = page.to_string().len();
        assert!(
            bytes <= MAX_RESPONSE_BYTES,
            "limit {limit:?} exceeded 4 KiB budget: {bytes} bytes"
        );
        let records = page["records"].as_array().expect("records array");
        assert_eq!(
            records.len(),
            1,
            "limit {limit:?} must emit exactly one omitted stub"
        );
        assert_eq!(records[0]["omitted"], true);
        assert_eq!(records[0]["group"], "hub_like_dependencies");
        assert_eq!(records[0]["index"], 0);
        assert_eq!(page["returned"], 0);
        assert_eq!(page["processed"], 1);
        assert_eq!(page["truncated"], true);
        assert_eq!(page["next_offset"], 1);
    }

    let mixed = ReviewKpis {
        hub_like_dependencies: vec![
            HubLikeDependency {
                module: format!("crates/hub-huge/{}", "m".repeat(1_500)),
                fan_in: 5,
                fan_out: 5,
                total_degree: 10,
                balance_ratio: 1.0,
            },
            HubLikeDependency {
                module: "crates/hub-small".to_string(),
                fan_in: 4,
                fan_out: 4,
                total_degree: 8,
                balance_ratio: 1.0,
            },
        ],
        ..ReviewKpis::default()
    };
    let page = kpi_value(Some(&mixed), &query_params(None, Some(0), Some(200)))
        .expect("mixed oversized page");
    assert!(page.to_string().len() <= MAX_RESPONSE_BYTES);
    assert_eq!(page["records"].as_array().expect("records").len(), 1);
    assert_eq!(page["returned"], 0);
    assert_eq!(page["processed"], 1);
    assert_eq!(page["truncated"], true);
    assert_eq!(page["next_offset"], 1);
}
