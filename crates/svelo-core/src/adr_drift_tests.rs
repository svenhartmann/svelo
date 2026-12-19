//! Fail-first unit tests for ADR drift core types and `ArchitectureConfig` /
//! `ArchitectureDecision` extensions (F3, Ticket 06).

use crate::adr_drift::{
    AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrDriftSummary, AdrGuardAssessment,
    AdrGuardKind, AdrGuardStatus,
};
use crate::architecture::{ArchitectureConfig, ArchitectureDecision};
use crate::config::Config;

#[test]
fn architecture_decision_guards_defaults_empty_and_preserves_legacy_json_and_toml() {
    let default_decision = ArchitectureDecision::default();
    assert!(default_decision.guards.is_empty());

    let empty_json = serde_json::to_string(&default_decision).expect("serialize default decision");
    assert!(
        !empty_json.contains("\"guards\""),
        "empty guards must be omitted from JSON: {empty_json}"
    );

    let legacy_json = r#"{
        "id": "ADR-0001",
        "title": "Layered Core",
        "status": "accepted",
        "chosen_option": "Clean layers",
        "alternatives": [],
        "trade_offs": [],
        "links": []
    }"#;
    let from_legacy_json: ArchitectureDecision =
        serde_json::from_str(legacy_json).expect("legacy decision JSON must deserialize");
    assert!(from_legacy_json.guards.is_empty());

    let legacy_toml = r#"
[[architecture.decisions]]
id = "ADR-0001"
title = "Layered Core"
status = "accepted"
chosen_option = "Clean layers"
"#;
    let from_legacy_toml: Config =
        toml::from_str(legacy_toml).expect("legacy decision TOML must parse");
    assert_eq!(from_legacy_toml.architecture.decisions.len(), 1);
    assert!(from_legacy_toml.architecture.decisions[0].guards.is_empty());

    let with_guards_toml = r#"
[[architecture.decisions]]
id = "ADR-0002"
title = "Domain Isolation"
status = "accepted"
chosen_option = "Strict guards"
guards = ["layer:domain", "dep:no-ui-to-db", "rule:domain-no-infra", "cypher:no-god-module"]
"#;
    let parsed: Config = toml::from_str(with_guards_toml).expect("guarded decision TOML");
    let decision = &parsed.architecture.decisions[0];
    assert_eq!(
        decision.guards,
        vec![
            "layer:domain",
            "dep:no-ui-to-db",
            "rule:domain-no-infra",
            "cypher:no-god-module",
        ]
    );
    let round_trip: ArchitectureDecision =
        serde_json::from_str(&serde_json::to_string(decision).unwrap()).unwrap();
    assert_eq!(round_trip, *decision);
}

#[test]
fn architecture_config_adr_dir_defaults_none_and_preserves_legacy_config() {
    let default_arch = ArchitectureConfig::default();
    assert_eq!(default_arch.adr_dir, None);

    let default_json = serde_json::to_string(&default_arch).expect("serialize ArchitectureConfig");
    assert!(
        !default_json.contains("\"adr_dir\""),
        "None adr_dir must be omitted from JSON: {default_json}"
    );

    let legacy_toml = r#"
[architecture]
goals = []
"#;
    let legacy_cfg: Config = toml::from_str(legacy_toml).expect("legacy architecture TOML");
    assert_eq!(legacy_cfg.architecture.adr_dir, None);

    let configured_toml = r#"
[architecture]
adr_dir = "docs/adr"
"#;
    let configured: Config = toml::from_str(configured_toml).expect("adr_dir TOML must parse");
    assert_eq!(configured.architecture.adr_dir.as_deref(), Some("docs/adr"));
    let json = serde_json::to_string(&configured.architecture).unwrap();
    assert!(json.contains("\"adr_dir\":\"docs/adr\""), "{json}");
    let back: ArchitectureConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back, configured.architecture);
}

#[test]
fn adr_drift_enums_serialize_as_canonical_snake_case() {
    for (status, expected) in [
        (AdrDriftStatus::Enforced, "\"enforced\""),
        (AdrDriftStatus::Drifted, "\"drifted\""),
        (AdrDriftStatus::PaperAdr, "\"paper_adr\""),
        (AdrDriftStatus::Unmeasured, "\"unmeasured\""),
        (AdrDriftStatus::Superseded, "\"superseded\""),
    ] {
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(json, expected);
        assert_eq!(
            serde_json::from_str::<AdrDriftStatus>(&json).unwrap(),
            status
        );
    }

    for (status, expected) in [
        (AdrGuardStatus::Enforced, "\"enforced\""),
        (AdrGuardStatus::Violated, "\"violated\""),
        (AdrGuardStatus::Unmeasured, "\"unmeasured\""),
        (AdrGuardStatus::MissingRule, "\"missing_rule\""),
    ] {
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(json, expected);
        assert_eq!(
            serde_json::from_str::<AdrGuardStatus>(&json).unwrap(),
            status
        );
    }

    for (kind, expected) in [
        (AdrGuardKind::Layer, "\"layer\""),
        (AdrGuardKind::DependencyRule, "\"dependency_rule\""),
        (AdrGuardKind::FitnessRule, "\"fitness_rule\""),
        (AdrGuardKind::CypherRule, "\"cypher_rule\""),
        (AdrGuardKind::Invalid, "\"invalid\""),
    ] {
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<AdrGuardKind>(&json).unwrap(), kind);
    }
}

#[test]
fn adr_drift_report_round_trips_through_json() {
    let report = AdrDriftReport {
        schema_version: 1,
        summary: AdrDriftSummary {
            total: 2,
            enforced: 1,
            drifted: 1,
            paper_adr: 0,
            unmeasured: 0,
            superseded: 0,
        },
        decisions: vec![
            AdrAssessment {
                id: "ADR-0001".into(),
                title: "Domain Isolation".into(),
                decision_status: "accepted".into(),
                status: AdrDriftStatus::Enforced,
                guards: vec![AdrGuardAssessment {
                    guard: "layer:domain".into(),
                    kind: AdrGuardKind::Layer,
                    target: "domain".into(),
                    status: AdrGuardStatus::Enforced,
                    finding_ids: vec![],
                    reason: None,
                }],
            },
            AdrAssessment {
                id: "ADR-0002".into(),
                title: "No UI to DB".into(),
                decision_status: "accepted".into(),
                status: AdrDriftStatus::Drifted,
                guards: vec![AdrGuardAssessment {
                    guard: "dep:no-ui-to-db".into(),
                    kind: AdrGuardKind::DependencyRule,
                    target: "no-ui-to-db".into(),
                    status: AdrGuardStatus::Violated,
                    finding_ids: vec!["dependency-rule:no-ui-to-db:abc123".into()],
                    reason: Some("1 violation found".into()),
                }],
            },
        ],
    };

    let json = serde_json::to_string(&report).expect("serialize AdrDriftReport");
    let back: AdrDriftReport = serde_json::from_str(&json).expect("deserialize AdrDriftReport");
    assert_eq!(back, report);
}
