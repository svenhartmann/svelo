use svelo_core::{Config, FitnessSeverity, builtin_packs};

use crate::fitness_packs::{effective_rules, effective_slot_globs, expand_packs};

#[test]
fn all_five_packs_expand_deterministically_with_no_residual_slot_selectors() {
    let mut cfg = Config::default();
    cfg.rules.packs = builtin_packs()
        .iter()
        .map(|p| format!("{}@{}", p.name, p.version))
        .collect();
    let expanded = expand_packs(&cfg.rules).expect("expand all 5 packs");
    let expected_count: usize = builtin_packs().iter().map(|p| p.rules.len()).sum();
    assert_eq!(expanded.len(), expected_count);
    for rule in &expanded {
        for field in [
            &rule.from,
            &rule.to,
            &rule.scope,
            &rule.unless,
            &rule.modules,
            &rule.public_api,
        ]
        .into_iter()
        .flatten()
        {
            for pattern in field.iter() {
                assert!(
                    !pattern.starts_with("slot:"),
                    "unexpanded slot {pattern:?} in rule {:?}",
                    rule.id
                );
            }
        }
    }
}

#[test]
fn pack_mapping_precedence_and_overrides_apply_precisely() {
    let cfg: Config = toml::from_str(
        r#"
[rules]
packs = ["clean-architecture@1", "modular-monolith"]

[rules.pack_mapping]
domain = ["core/domain/**"]
public_api = ["global_api/**"]

[rules.pack_mapping.modular-monolith]
public_api = ["index.ts", "facade/**"]

[rules.pack_overrides]
disabled = ["clean-architecture/domain-cohesion"]
warn = ["modular-monolith/public-api-only"]
error = ["clean-architecture/ui-no-adapters"]

[[rules.custom]]
id = "extra-custom"
kind = "require_owner"
"#,
    )
    .expect("parse config");

    let mm_pack = svelo_core::find_pack("modular-monolith").unwrap();
    assert_eq!(
        effective_slot_globs(mm_pack, "public_api", &cfg.rules.pack_mapping),
        vec!["index.ts", "facade/**"],
        "pack-scoped mapping must override global mapping"
    );
    let clean_pack = svelo_core::find_pack("clean-architecture").unwrap();
    assert_eq!(
        effective_slot_globs(clean_pack, "domain", &cfg.rules.pack_mapping),
        vec!["core/domain/**"],
        "global mapping must override pack default"
    );

    let rules = effective_rules(&cfg.rules).expect("effective rules");
    assert!(
        !rules
            .iter()
            .any(|r| r.id == "clean-architecture/domain-cohesion"),
        "disabled rule must be excluded"
    );
    let public_api_rule = rules
        .iter()
        .find(|r| r.id == "modular-monolith/public-api-only")
        .unwrap();
    assert_eq!(public_api_rule.severity, FitnessSeverity::Warn);
    assert_eq!(
        public_api_rule.public_api.as_ref().unwrap().as_slice(),
        ["index.ts", "facade/**"]
    );
    let ui_rule = rules
        .iter()
        .find(|r| r.id == "clean-architecture/ui-no-adapters")
        .unwrap();
    assert_eq!(ui_rule.severity, FitnessSeverity::Error);
    assert_eq!(rules.last().unwrap().id, "extra-custom");
}
