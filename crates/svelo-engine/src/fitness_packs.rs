//! Built-in rule pack expansion into the uniform `CustomRule` IR (ADR 0032).
//!
//! Resolves `slot:<name>` selectors through `[rules.pack_mapping]` with
//! precedence `pack-scoped > global > pack default` and applies
//! `[rules.pack_overrides]` (`disabled`, `warn`, `error`).

use svelo_core::{
    CustomRule, FitnessSeverity, PackDef, PackMappingConfig, RulesConfig, StringOrList, SveloError,
    resolve_pack,
};

/// Resolve the effective globs for `slot` of `pack`:
/// pack-scoped mapping > global mapping > pack slot default globs.
pub fn effective_slot_globs(
    pack: &PackDef,
    slot: &str,
    mapping: &PackMappingConfig,
) -> Vec<String> {
    if let Some(pack_slots) = mapping.per_pack.get(pack.name)
        && let Some(values) = pack_slots.get(slot)
    {
        return values.as_slice().to_vec();
    }
    if let Some(values) = mapping.global.get(slot) {
        return values.as_slice().to_vec();
    }
    pack.slot(slot)
        .map(|s| s.default_globs.iter().map(|g| (*g).to_string()).collect())
        .unwrap_or_default()
}

/// Expand all enabled built-in packs in `[rules] packs` deterministically into `CustomRule`s.
pub fn expand_packs(rules: &RulesConfig) -> Result<Vec<CustomRule>, SveloError> {
    let mut expanded = Vec::new();
    for spec in &rules.packs {
        let pack = resolve_pack(spec).map_err(SveloError::Config)?;
        for template in pack.rules {
            if rules
                .pack_overrides
                .disabled
                .iter()
                .any(|id| id == template.id)
            {
                continue;
            }
            let mut rule = template.to_custom_rule();
            apply_severity_override(&mut rule, rules);
            expand_rule_slots(&mut rule, pack, &rules.pack_mapping);
            expanded.push(rule);
        }
    }
    Ok(expanded)
}

/// All effective fitness rules: expanded built-in packs followed by `[[rules.custom]]`.
pub fn effective_rules(rules: &RulesConfig) -> Result<Vec<CustomRule>, SveloError> {
    let mut all = expand_packs(rules)?;
    all.extend(rules.custom.iter().cloned());
    Ok(all)
}

fn apply_severity_override(rule: &mut CustomRule, rules: &RulesConfig) {
    if rules.pack_overrides.warn.iter().any(|id| id == &rule.id) {
        rule.severity = FitnessSeverity::Warn;
    } else if rules.pack_overrides.error.iter().any(|id| id == &rule.id) {
        rule.severity = FitnessSeverity::Error;
    }
}

fn expand_rule_slots(rule: &mut CustomRule, pack: &PackDef, mapping: &PackMappingConfig) {
    for field in [
        &mut rule.from,
        &mut rule.to,
        &mut rule.scope,
        &mut rule.unless,
        &mut rule.modules,
        &mut rule.public_api,
    ] {
        if let Some(list) = field.as_mut() {
            *list = expand_selector_list(list, pack, mapping);
        }
    }
}

fn expand_selector_list(
    list: &StringOrList,
    pack: &PackDef,
    mapping: &PackMappingConfig,
) -> StringOrList {
    let mut out = Vec::with_capacity(list.len());
    for item in list.iter() {
        if let Some(slot_name) = item.trim().strip_prefix("slot:") {
            out.extend(effective_slot_globs(pack, slot_name, mapping));
        } else {
            out.push(item.clone());
        }
    }
    StringOrList(out)
}
