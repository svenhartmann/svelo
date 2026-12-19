//! Strict validation of `[rules]` fitness packs and `[[rules.custom]]` rules (ADR 0032).
//!
//! Runs inside `validate_config` before any extraction starts, returning
//! `SveloError::Config` (CLI exit code 3) with exact field paths.

use std::collections::BTreeSet;

use svelo_core::{
    CustomRule, FitnessRuleKind, PackDef, PackMappingConfig, PackOverridesConfig, RulesConfig,
    StringOrList, SveloError, builtin_packs, find_pack, resolve_pack,
};

#[path = "fitness_validate_deep.rs"]
pub(crate) mod deep;

pub const MAX_CUSTOM_RULES: usize = 500;
pub const MAX_PATTERNS_PER_LIST: usize = 100;
pub const MAX_PATTERN_BYTES: usize = 1024;

fn cfg(field: &str, message: &str) -> SveloError {
    SveloError::Config(format!("{field}: {message}"))
}

/// Validate all fitness packs, pack mappings, overrides, and custom rules.
pub fn validate_fitness_rules(rules: &RulesConfig) -> Result<(), SveloError> {
    let active_packs = validate_packs(rules)?;
    validate_pack_mapping(&rules.pack_mapping, &active_packs)?;
    validate_pack_overrides(&rules.pack_overrides, &active_packs)?;
    validate_custom_rules(&rules.custom, &active_packs)?;
    deep::validate_cypher_rules(&rules.cypher, &rules.custom, &active_packs)?;
    Ok(())
}

fn validate_packs(rules: &RulesConfig) -> Result<Vec<&'static PackDef>, SveloError> {
    let mut active = Vec::with_capacity(rules.packs.len());
    let mut seen = BTreeSet::new();
    for (index, spec) in rules.packs.iter().enumerate() {
        let field = format!("rules.packs[{index}]");
        let pack = resolve_pack(spec).map_err(|msg| cfg(&field, &msg))?;
        if !seen.insert(pack.name) {
            return Err(cfg(&field, &format!("duplicate pack {:?}", pack.name)));
        }
        active.push(pack);
    }
    Ok(active)
}

fn validate_pack_mapping(
    mapping: &PackMappingConfig,
    active: &[&'static PackDef],
) -> Result<(), SveloError> {
    let candidate_packs: Vec<&'static PackDef> = if active.is_empty() {
        builtin_packs().iter().collect()
    } else {
        active.to_vec()
    };
    for (slot, patterns) in &mapping.global {
        let field = format!("rules.pack_mapping.{slot}");
        if !candidate_packs.iter().any(|pack| pack.has_slot(slot)) {
            return Err(cfg(&field, &format!("unknown pack slot {slot:?}")));
        }
        validate_selector_list(Some(patterns), &field, true, false)?;
    }
    for (pack_name, slots) in &mapping.per_pack {
        let pack_field = format!("rules.pack_mapping.{pack_name}");
        let Some(pack) = find_pack(pack_name) else {
            return Err(cfg(
                &pack_field,
                &format!("unknown rule pack {pack_name:?}"),
            ));
        };
        for (slot, patterns) in slots {
            let field = format!("{pack_field}.{slot}");
            if !pack.has_slot(slot) {
                return Err(cfg(
                    &field,
                    &format!("unknown slot {slot:?} for pack {pack_name:?}"),
                ));
            }
            validate_selector_list(Some(patterns), &field, true, false)?;
        }
    }
    Ok(())
}

fn validate_pack_overrides(
    overrides: &PackOverridesConfig,
    active: &[&'static PackDef],
) -> Result<(), SveloError> {
    let active_ids: BTreeSet<&str> = active
        .iter()
        .flat_map(|pack| pack.rules.iter().map(|rule| rule.id))
        .collect();
    let all_ids: BTreeSet<&str> = builtin_packs()
        .iter()
        .flat_map(|pack| pack.rules.iter().map(|rule| rule.id))
        .collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (bucket, ids) in [
        ("disabled", &overrides.disabled),
        ("warn", &overrides.warn),
        ("error", &overrides.error),
    ] {
        for (index, id) in ids.iter().enumerate() {
            let field = format!("rules.pack_overrides.{bucket}[{index}]");
            if !all_ids.contains(id.as_str()) {
                return Err(cfg(&field, &format!("unknown pack rule id {id:?}")));
            }
            if !active_ids.contains(id.as_str()) {
                return Err(cfg(
                    &field,
                    &format!("pack rule {id:?} belongs to a pack not enabled in rules.packs"),
                ));
            }
            if !seen.insert(id.as_str()) {
                return Err(cfg(
                    &field,
                    &format!("conflicting or duplicate override for pack rule {id:?}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_custom_rules(
    custom: &[CustomRule],
    active: &[&'static PackDef],
) -> Result<(), SveloError> {
    if custom.len() > MAX_CUSTOM_RULES {
        return Err(cfg(
            "rules.custom",
            &format!("at most {MAX_CUSTOM_RULES} custom rules are allowed"),
        ));
    }
    let active_pack_ids: BTreeSet<&str> = active
        .iter()
        .flat_map(|pack| pack.rules.iter().map(|rule| rule.id))
        .collect();
    let mut seen_ids = BTreeSet::new();
    for (index, rule) in custom.iter().enumerate() {
        let prefix = format!("rules.custom[{index}]");
        let id_field = format!("{prefix}.id");
        validate_rule_id(&rule.id, &id_field)?;
        if !seen_ids.insert(rule.id.as_str()) {
            return Err(cfg(&id_field, &format!("duplicate rule id {:?}", rule.id)));
        }
        if active_pack_ids.contains(rule.id.as_str()) {
            return Err(cfg(
                &id_field,
                &format!("collides with active pack rule id {:?}", rule.id),
            ));
        }
        let Some(kind) = rule.kind else {
            return Err(cfg(&format!("{prefix}.kind"), "missing required rule kind"));
        };
        validate_kind_fields(rule, kind, &prefix)?;
    }
    Ok(())
}

/// Rule ids must match `^[a-z0-9][a-z0-9_-]*$` (no `:`, no whitespace, no control chars).
fn validate_rule_id(id: &str, field: &str) -> Result<(), SveloError> {
    let bytes = id.as_bytes();
    let valid_start = bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let valid_rest = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_');
    if !valid_start || !valid_rest {
        return Err(cfg(
            field,
            &format!("invalid rule id {id:?}; must match ^[a-z0-9][a-z0-9_-]*$"),
        ));
    }
    Ok(())
}

fn validate_kind_fields(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    prefix: &str,
) -> Result<(), SveloError> {
    let allowed: &[&str] = match kind {
        FitnessRuleKind::ForbidDependency | FitnessRuleKind::AllowOnlyDependencies => {
            &["from", "to", "unless", "on_unmeasured"]
        }
        FitnessRuleKind::Metric => &[
            "scope",
            "unless",
            "level",
            "max_lcom4",
            "max_cbo",
            "max_wmc",
            "max_fan_in",
            "max_fan_out",
            "max_file_lines",
            "on_unmeasured",
        ],
        FitnessRuleKind::ForbidSharedTable => {
            &["scope", "unless", "unless_contracted", "access_mode"]
        }
        FitnessRuleKind::ForbidDirectTableAccess => &["scope", "unless", "access_mode"],
        FitnessRuleKind::ForbidSyncCallFromEventHandler
        | FitnessRuleKind::ForbidServiceSelfCall => &["scope", "unless"],
        FitnessRuleKind::RequireOwner => &["scope", "unless", "on_unmeasured"],
        FitnessRuleKind::OnlyDependOnPublicApi => &["modules", "public_api", "unless"],
        FitnessRuleKind::NamingConvention => &["scope", "must_match", "must_not_match", "unless"],
    };
    reject_disallowed_fields(rule, kind, allowed, prefix)?;
    validate_kind_payload(rule, kind, prefix)
}

fn reject_disallowed_fields(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    allowed: &[&str],
    prefix: &str,
) -> Result<(), SveloError> {
    let present: [(&str, bool); 18] = [
        ("from", rule.from.is_some()),
        ("to", rule.to.is_some()),
        ("scope", rule.scope.is_some()),
        ("unless", rule.unless.is_some()),
        ("modules", rule.modules.is_some()),
        ("public_api", rule.public_api.is_some()),
        ("must_match", rule.must_match.is_some()),
        ("must_not_match", rule.must_not_match.is_some()),
        ("level", rule.level.is_some()),
        ("max_lcom4", rule.max_lcom4.is_some()),
        ("max_cbo", rule.max_cbo.is_some()),
        ("max_wmc", rule.max_wmc.is_some()),
        ("max_fan_in", rule.max_fan_in.is_some()),
        ("max_fan_out", rule.max_fan_out.is_some()),
        ("max_file_lines", rule.max_file_lines.is_some()),
        ("on_unmeasured", rule.on_unmeasured.is_some()),
        ("access_mode", rule.access_mode.is_some()),
        ("unless_contracted", rule.unless_contracted.is_some()),
    ];
    for (name, is_set) in present {
        if is_set && !allowed.contains(&name) {
            return Err(cfg(
                &format!("{prefix}.{name}"),
                &format!("field {name:?} is not allowed for kind {:?}", kind.as_str()),
            ));
        }
    }
    Ok(())
}

fn validate_kind_payload(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    prefix: &str,
) -> Result<(), SveloError> {
    match kind {
        FitnessRuleKind::ForbidDependency | FitnessRuleKind::AllowOnlyDependencies => {
            let allow_empty_to = kind == FitnessRuleKind::AllowOnlyDependencies;
            validate_selector_list(rule.from.as_ref(), &format!("{prefix}.from"), true, false)?;
            validate_selector_list(
                rule.to.as_ref(),
                &format!("{prefix}.to"),
                true,
                allow_empty_to,
            )?;
            validate_edge_unless(rule.unless.as_ref(), &format!("{prefix}.unless"))
        }
        FitnessRuleKind::Metric => validate_metric_payload(rule, prefix),
        FitnessRuleKind::OnlyDependOnPublicApi | FitnessRuleKind::NamingConvention => {
            validate_encap_or_naming_payload(rule, kind, prefix)
        }
        _ => validate_service_or_owner_payload(rule, kind, prefix),
    }
}

fn validate_metric_payload(rule: &CustomRule, prefix: &str) -> Result<(), SveloError> {
    validate_selector_list(rule.scope.as_ref(), &format!("{prefix}.scope"), true, false)?;
    validate_selector_list(
        rule.unless.as_ref(),
        &format!("{prefix}.unless"),
        false,
        false,
    )?;
    let thresholds = [
        ("max_lcom4", rule.max_lcom4),
        ("max_cbo", rule.max_cbo),
        ("max_wmc", rule.max_wmc),
        ("max_fan_in", rule.max_fan_in),
        ("max_fan_out", rule.max_fan_out),
        ("max_file_lines", rule.max_file_lines),
    ];
    let mut any_set = false;
    for (name, value) in thresholds {
        if let Some(limit) = value {
            any_set = true;
            if limit == 0 {
                return Err(cfg(&format!("{prefix}.{name}"), "must be at least 1"));
            }
        }
    }
    if !any_set {
        return Err(cfg(
            prefix,
            "metric rule must specify at least one threshold (max_lcom4, max_cbo, max_wmc, max_fan_in, max_fan_out, or max_file_lines)",
        ));
    }
    Ok(())
}

fn validate_encap_or_naming_payload(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    prefix: &str,
) -> Result<(), SveloError> {
    if kind == FitnessRuleKind::OnlyDependOnPublicApi {
        validate_glob_list(rule.modules.as_ref(), &format!("{prefix}.modules"), true)?;
        validate_glob_list(
            rule.public_api.as_ref(),
            &format!("{prefix}.public_api"),
            false,
        )?;
        return validate_edge_unless(rule.unless.as_ref(), &format!("{prefix}.unless"));
    }
    validate_selector_list(rule.scope.as_ref(), &format!("{prefix}.scope"), true, false)?;
    validate_selector_list(
        rule.unless.as_ref(),
        &format!("{prefix}.unless"),
        false,
        false,
    )?;
    if rule.must_match.is_none() && rule.must_not_match.is_none() {
        return Err(cfg(
            prefix,
            "naming_convention requires at least one of must_match or must_not_match",
        ));
    }
    validate_glob_list(
        rule.must_match.as_ref(),
        &format!("{prefix}.must_match"),
        false,
    )?;
    validate_glob_list(
        rule.must_not_match.as_ref(),
        &format!("{prefix}.must_not_match"),
        false,
    )
}

fn validate_service_or_owner_payload(
    rule: &CustomRule,
    kind: FitnessRuleKind,
    prefix: &str,
) -> Result<(), SveloError> {
    let scope_required = kind == FitnessRuleKind::ForbidDirectTableAccess;
    validate_selector_list(
        rule.scope.as_ref(),
        &format!("{prefix}.scope"),
        scope_required,
        false,
    )?;
    let unless_field = format!("{prefix}.unless");
    match kind {
        FitnessRuleKind::ForbidSharedTable => {
            validate_shared_table_unless(rule.unless.as_ref(), &unless_field)
        }
        FitnessRuleKind::ForbidSyncCallFromEventHandler => {
            validate_edge_unless(rule.unless.as_ref(), &unless_field)
        }
        _ => validate_selector_list(rule.unless.as_ref(), &unless_field, false, false),
    }
}

fn validate_selector_list(
    list: Option<&StringOrList>,
    field: &str,
    required: bool,
    allow_empty: bool,
) -> Result<(), SveloError> {
    let Some(values) = list else {
        if required {
            return Err(cfg(field, "missing required selector list"));
        }
        return Ok(());
    };
    if values.len() > MAX_PATTERNS_PER_LIST {
        return Err(cfg(
            field,
            &format!("at most {MAX_PATTERNS_PER_LIST} patterns are allowed per list"),
        ));
    }
    if values.is_empty() && !allow_empty {
        return Err(cfg(field, "must contain at least one selector"));
    }
    for (index, item) in values.iter().enumerate() {
        validate_selector(item, &format!("{field}[{index}]"))?;
    }
    Ok(())
}

fn validate_glob_list(
    list: Option<&StringOrList>,
    field: &str,
    required: bool,
) -> Result<(), SveloError> {
    let Some(values) = list else {
        if required {
            return Err(cfg(field, "missing required glob list"));
        }
        return Ok(());
    };
    if values.len() > MAX_PATTERNS_PER_LIST {
        return Err(cfg(
            field,
            &format!("at most {MAX_PATTERNS_PER_LIST} patterns are allowed per list"),
        ));
    }
    if values.is_empty() {
        return Err(cfg(field, "must contain at least one pattern"));
    }
    for (index, item) in values.iter().enumerate() {
        let item_field = format!("{field}[{index}]");
        let pattern = item.strip_prefix("path:").unwrap_or(item.as_str());
        if let Some((prefix, _)) = item.split_once(':')
            && prefix != "path"
        {
            return Err(cfg(
                &item_field,
                &format!("unexpected selector prefix '{prefix}:'; expected a path glob"),
            ));
        }
        validate_glob_pattern(pattern, &item_field)?;
    }
    Ok(())
}

fn validate_edge_unless(list: Option<&StringOrList>, field: &str) -> Result<(), SveloError> {
    let Some(values) = list else {
        return Ok(());
    };
    if values.len() > MAX_PATTERNS_PER_LIST {
        return Err(cfg(
            field,
            &format!("at most {MAX_PATTERNS_PER_LIST} patterns are allowed per list"),
        ));
    }
    for (index, raw) in values.iter().enumerate() {
        let item_field = format!("{field}[{index}]");
        if raw.len() > MAX_PATTERN_BYTES {
            return Err(cfg(
                &item_field,
                &format!("pattern exceeds {MAX_PATTERN_BYTES} bytes"),
            ));
        }
        let Some((left, right)) = raw.split_once("->") else {
            return Err(cfg(
                &item_field,
                "edge exception must use '<from> -> <to>' syntax",
            ));
        };
        if right.contains("->") {
            return Err(cfg(
                &item_field,
                "edge exception must contain a single '->'",
            ));
        }
        validate_selector(left.trim(), &item_field)?;
        validate_selector(right.trim(), &item_field)?;
    }
    Ok(())
}

fn validate_shared_table_unless(
    list: Option<&StringOrList>,
    field: &str,
) -> Result<(), SveloError> {
    let Some(values) = list else {
        return Ok(());
    };
    if values.len() > MAX_PATTERNS_PER_LIST {
        return Err(cfg(
            field,
            &format!("at most {MAX_PATTERNS_PER_LIST} patterns are allowed per list"),
        ));
    }
    for (index, raw) in values.iter().enumerate() {
        validate_shared_table_exception(raw, &format!("{field}[{index}]"))?;
    }
    Ok(())
}

fn validate_shared_table_exception(raw: &str, field: &str) -> Result<(), SveloError> {
    if raw.len() > MAX_PATTERN_BYTES {
        return Err(cfg(
            field,
            &format!("pattern exceeds {MAX_PATTERN_BYTES} bytes"),
        ));
    }
    let Some((left, right)) = raw.split_once("->") else {
        let table_glob = raw.trim().strip_prefix("table:").ok_or_else(|| {
            cfg(
                field,
                "forbid_shared_table unless must be 'table:<glob>' or '<service> -> table:<glob>'",
            )
        })?;
        return validate_glob_pattern(table_glob, field);
    };
    if right.contains("->") {
        return Err(cfg(field, "exception must contain a single '->'"));
    }
    let service = left.trim();
    if let Some((prefix, _)) = service.split_once(':')
        && prefix != "service"
    {
        return Err(cfg(
            field,
            &format!("left side must be a service selector, found '{prefix}:'"),
        ));
    }
    let svc_glob = service.strip_prefix("service:").unwrap_or(service);
    validate_glob_pattern(svc_glob, field)?;
    let table_glob = right.trim().strip_prefix("table:").ok_or_else(|| {
        cfg(
            field,
            "right side of forbid_shared_table unless must be 'table:<glob>'",
        )
    })?;
    validate_glob_pattern(table_glob, field)
}

/// Validate one selector (`path:`, `layer:`, `owner:`, `service:`, `table:`, or bare glob).
pub(crate) fn validate_selector(raw: &str, field: &str) -> Result<(), SveloError> {
    if raw.len() > MAX_PATTERN_BYTES {
        return Err(cfg(
            field,
            &format!("pattern exceeds {MAX_PATTERN_BYTES} bytes"),
        ));
    }
    if raw.trim().is_empty() || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(cfg(
            field,
            "selector must be nonempty without control characters",
        ));
    }
    let Some((prefix, rest)) = raw.split_once(':') else {
        return validate_glob_pattern(raw, field);
    };
    match prefix {
        "path" | "service" | "table" => validate_glob_pattern(rest, field),
        "layer" | "owner" => {
            if rest.is_empty() || rest.trim() != rest || rest.chars().any(char::is_whitespace) {
                return Err(cfg(field, &format!("invalid {prefix}: value {rest:?}")));
            }
            Ok(())
        }
        "slot" => Err(cfg(
            field,
            "selector prefix 'slot:' is reserved for built-in rule packs",
        )),
        other => Err(cfg(
            field,
            &format!(
                "unknown selector prefix '{other}:'; expected path:, layer:, owner:, service:, or table:"
            ),
        )),
    }
}

fn validate_glob_pattern(pattern: &str, field: &str) -> Result<(), SveloError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(cfg(
            field,
            &format!("pattern exceeds {MAX_PATTERN_BYTES} bytes"),
        ));
    }
    if pattern.trim().is_empty() || pattern.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(cfg(
            field,
            "glob pattern must be nonempty without control characters",
        ));
    }
    globset::Glob::new(pattern).map_err(|err| cfg(field, &err.to_string()))?;
    Ok(())
}
