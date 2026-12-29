//! Unit tests for the 4 new structural KPIs in Start -> Key figures (SPEC: R1):
//! `system_propagation_cost`, `decoupling_level`, `core_periphery`, and `hub_like_dependencies`.

use slint::Model;
use svelo_engine::core::{
    CorePeriphery, DecouplingLevel, HubLikeDependency, ReviewKpis, SystemPropagationCost,
};

use super::kpis::{self, Glance, card};
use super::kpis_profile;
use crate::format::Locale;
use crate::tab_support::texts_check;
use crate::ui::{StartGlance, StartKpiCard, StartModel};

fn structural_kpis() -> ReviewKpis {
    ReviewKpis {
        system_propagation_cost: Some(SystemPropagationCost {
            ccd: 1_032,
            nodes: 50,
            pc: 0.4128,
        }),
        decoupling_level: Some(DecouplingLevel {
            dl: 0.7426,
            independent_modules: 12,
            design_rule_nodes: 3,
            layers: 4,
            total_nodes: 15,
        }),
        core_periphery: Some(CorePeriphery {
            core: 4,
            shared: 6,
            control: 2,
            periphery: 5,
            isolated: 3,
            total: 20,
            core_share: 0.2,
            shared_share: 0.3,
            control_share: 0.1,
            periphery_share: 0.25,
            isolated_share: 0.15,
        }),
        hub_like_dependencies: vec![
            HubLikeDependency {
                module: "ui/dashboard".into(),
                fan_in: 4,
                fan_out: 4,
                total_degree: 8,
                balance_ratio: 1.0,
            },
            HubLikeDependency {
                module: "core/zeta".into(),
                fan_in: 7,
                fan_out: 8,
                total_degree: 15,
                balance_ratio: 7.0 / 8.0,
            },
            HubLikeDependency {
                module: "core/alpha".into(),
                fan_in: 9,
                fan_out: 6,
                total_degree: 15,
                balance_ratio: 6.0 / 9.0,
            },
        ],
        ..Default::default()
    }
}

fn card_of(cards: &[StartKpiCard], kind: i32) -> &StartKpiCard {
    cards
        .iter()
        .find(|c| c.kind == kind)
        .unwrap_or_else(|| panic!("expected KPI card kind {kind}"))
}

/// Extract every `@tr("...")` message template from a Slint file.
fn tr_texts(slint: &str) -> Vec<String> {
    slint
        .split("@tr(\"")
        .skip(1)
        .map(|rest| {
            let mut out = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => out.extend(chars.next()),
                    c => out.push(c),
                }
            }
            out
        })
        .collect()
}

// SPEC: R1
#[test]
fn system_propagation_cost_card_formats_percent_and_ccd_over_n_squared() {
    assert_eq!(card::SYSTEM_PC, 9);
    let g = Glance::new(Some(structural_kpis()), &[], &[]);

    let (en_cards, en_missing) = kpis::cards(&g, Locale::En);
    assert!(!en_missing.contains(&card::SYSTEM_PC));
    let en = card_of(&en_cards, card::SYSTEM_PC);
    assert!(!en.empty);
    assert_eq!(en.node, "");
    assert_eq!(en.value, "41.3%");
    assert_eq!(en.a, "1,032");
    assert_eq!(en.b, "2,500");

    let (de_cards, _) = kpis::cards(&g, Locale::De);
    let de = card_of(&de_cards, card::SYSTEM_PC);
    assert_eq!(de.value, "41,3\u{a0}%");
    assert_eq!(de.a, "1.032");
    assert_eq!(de.b, "2.500");
}

// SPEC: R1
#[test]
fn decoupling_level_card_formats_percent_independent_modules_and_layers() {
    assert_eq!(card::DECOUPLING, 10);
    let g = Glance::new(Some(structural_kpis()), &[], &[]);

    let (en_cards, en_missing) = kpis::cards(&g, Locale::En);
    assert!(!en_missing.contains(&card::DECOUPLING));
    let en = card_of(&en_cards, card::DECOUPLING);
    assert!(!en.empty);
    assert_eq!(en.node, "");
    assert_eq!(en.value, "74.3%");
    assert_eq!(en.a, "12");
    assert_eq!(en.b, "4");

    let (de_cards, _) = kpis::cards(&g, Locale::De);
    let de = card_of(&de_cards, card::DECOUPLING);
    assert_eq!(de.value, "74,3\u{a0}%");
    assert_eq!(de.a, "12");
    assert_eq!(de.b, "4");
}

// SPEC: R1
#[test]
fn hub_like_card_counts_hubs_picks_top_with_tie_break_and_links_graph_node() {
    assert_eq!(card::HUB_LIKE, 11);
    let g = Glance::new(Some(structural_kpis()), &[], &[]);
    let (cards, missing) = kpis::cards(&g, Locale::En);
    assert!(!missing.contains(&card::HUB_LIKE));

    let kinds: Vec<i32> = cards.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [
            card::PROPAGATION,
            card::SDP,
            card::LEAKS,
            card::SYSTEM_PC,
            card::DECOUPLING,
            card::HUB_LIKE,
        ]
    );

    let hub = card_of(&cards, card::HUB_LIKE);
    assert!(!hub.empty);
    assert_eq!(hub.value, "3");
    assert_eq!(hub.node, "core/alpha");
    assert_eq!(hub.a, "core/alpha");
    assert_eq!(hub.b, "9");
    assert_eq!(hub.c, "6");

    let higher_degree = ReviewKpis {
        hub_like_dependencies: vec![
            HubLikeDependency {
                module: "a/small".into(),
                fan_in: 5,
                fan_out: 5,
                total_degree: 10,
                balance_ratio: 1.0,
            },
            HubLikeDependency {
                module: "z/mega".into(),
                fan_in: 13,
                fan_out: 9,
                total_degree: 22,
                balance_ratio: 9.0 / 13.0,
            },
        ],
        ..Default::default()
    };
    let (cards2, _) = kpis::cards(&Glance::new(Some(higher_degree), &[], &[]), Locale::En);
    let top = card_of(&cards2, card::HUB_LIKE);
    assert_eq!(top.value, "2");
    assert_eq!(top.node, "z/mega");
    assert_eq!(
        (top.a.as_str(), top.b.as_str(), top.c.as_str()),
        ("z/mega", "13", "9")
    );
}

// SPEC: R1
#[test]
fn empty_hub_like_dependencies_renders_empty_card_not_missing() {
    let g = Glance::new(Some(ReviewKpis::default()), &[], &[]);
    let (cards, missing) = kpis::cards(&g, Locale::En);
    assert!(!missing.contains(&card::HUB_LIKE));

    let hub = card_of(&cards, card::HUB_LIKE);
    assert!(hub.empty, "empty hub list should render None recorded");
    assert_eq!(hub.node, "");
    assert_eq!(hub.a, "");
}

// SPEC: R1
#[test]
fn unmeasured_structural_kpis_land_in_missing_and_keep_core_periphery_unknown() {
    let k = ReviewKpis::default();
    let g = Glance::new(Some(k.clone()), &[], &[]);

    let (cards, missing) = kpis::cards(&g, Locale::En);
    assert!(missing.contains(&card::SYSTEM_PC));
    assert!(missing.contains(&card::DECOUPLING));
    assert!(cards.iter().all(|c| c.kind != card::SYSTEM_PC));
    assert!(cards.iter().all(|c| c.kind != card::DECOUPLING));

    let mut gl = StartGlance::default();
    kpis_profile::fill(&mut gl, &StartGlance::default(), &k, &[], Locale::En);
    assert!(!gl.core_periphery_known);

    let mut model = StartModel::default();
    kpis::fill(&mut model, &StartModel::default(), &g, "demo", Locale::En);
    assert!(!model.glance.core_periphery_known);
    let model_missing: Vec<i32> = model.glance.missing.iter().collect();
    assert!(model_missing.contains(&card::SYSTEM_PC));
    assert!(model_missing.contains(&card::DECOUPLING));
}

// SPEC: R1
#[test]
fn core_periphery_populates_five_counts_and_shares_in_start_glance() {
    let k = structural_kpis();
    let mut gl = StartGlance::default();
    kpis_profile::fill(&mut gl, &StartGlance::default(), &k, &[], Locale::En);

    assert!(gl.core_periphery_known);
    assert_eq!(gl.cp_core, 4);
    assert_eq!(gl.cp_shared, 6);
    assert_eq!(gl.cp_control, 2);
    assert_eq!(gl.cp_periphery, 5);
    assert_eq!(gl.cp_isolated, 3);
    assert!((gl.cp_core_share - 0.2).abs() < 1e-5);
    assert!((gl.cp_shared_share - 0.3).abs() < 1e-5);
    assert!((gl.cp_control_share - 0.1).abs() < 1e-5);
    assert!((gl.cp_periphery_share - 0.25).abs() < 1e-5);
    assert!((gl.cp_isolated_share - 0.15).abs() < 1e-5);

    let g = Glance::new(Some(k), &[], &[]);
    let mut model = StartModel::default();
    kpis::fill(&mut model, &StartModel::default(), &g, "demo", Locale::En);
    assert!(model.glance.core_periphery_known);
    assert_eq!(model.glance.cp_core, 4);
    assert_eq!(model.glance.cp_isolated, 3);
}

// SPEC: R1
#[test]
fn start_kpis_slint_covers_structural_kpis_with_german_translations() {
    let slint = include_str!("../../../svelo-desktop-ui/ui/start_kpis.slint");
    assert!(
        slint.contains("core-periphery-known"),
        "start_kpis.slint must bind core-periphery-known in the profile section"
    );

    let texts = tr_texts(slint);
    let lower: Vec<String> = texts.iter().map(|s| s.to_lowercase()).collect();
    assert!(
        lower
            .iter()
            .any(|s| s.contains("system") && s.contains("propagation cost")),
        "missing System Propagation Cost label in start_kpis.slint"
    );
    for needle in [
        "decoupling",
        "hub-like",
        "core-periphery",
        "shared",
        "control",
        "periphery",
        "isolated",
    ] {
        assert!(
            lower.iter().any(|s| s.contains(needle)),
            "missing translatable `{needle}` text in start_kpis.slint"
        );
    }

    let po = texts_check::po_de();
    let missing: Vec<&String> = texts
        .iter()
        .filter(|t| po.get(*t).is_none_or(String::is_empty))
        .collect();
    assert!(
        missing.is_empty(),
        "missing German translations for start_kpis.slint: {missing:?}"
    );
}
