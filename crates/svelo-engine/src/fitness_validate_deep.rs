//! Validation of deep-analysis configuration sections (ADR 0035):
//! `[[rules.cypher]]`, `[review.hotspot_thresholds]`, and `[services]`.
//!
//! Leaf sibling module of `fitness_validate.rs` with no `super::` imports
//! to avoid file cycles and stay within per-module compactness ceilings.

use std::collections::BTreeSet;

use svelo_core::{
    CustomRule, CypherRule, HotspotThresholdsConfig, PackDef, ServicesConfig, SveloError,
};

const MAX_CYPHER_RULES: usize = 500;
const MAX_SERVICE_PATTERNS: usize = 500;
const MAX_PATTERN_BYTES: usize = 1024;
const CYPHER_VALIDATE_LIMIT: usize = 1000;

fn cfg(field: &str, message: &str) -> SveloError {
    SveloError::Config(format!("{field}: {message}"))
}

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

/// Validate `[[rules.cypher]]` in all builds (slim and `db`).
pub(crate) fn validate_cypher_rules(
    cypher: &[CypherRule],
    custom: &[CustomRule],
    active: &[&'static PackDef],
) -> Result<(), SveloError> {
    if cypher.len() > MAX_CYPHER_RULES {
        return Err(cfg(
            "rules.cypher",
            &format!("at most {MAX_CYPHER_RULES} cypher rules are allowed"),
        ));
    }
    let mut seen_ids: BTreeSet<&str> = active
        .iter()
        .flat_map(|pack| pack.rules.iter().map(|rule| rule.id))
        .chain(custom.iter().map(|rule| rule.id.as_str()))
        .collect();
    for (index, rule) in cypher.iter().enumerate() {
        let prefix = format!("rules.cypher[{index}]");
        let id_field = format!("{prefix}.id");
        validate_rule_id(&rule.id, &id_field)?;
        if !seen_ids.insert(rule.id.as_str()) {
            return Err(cfg(&id_field, &format!("duplicate rule id {:?}", rule.id)));
        }
        validate_cypher_query(&rule.query, &format!("{prefix}.query"))?;
    }
    Ok(())
}

fn validate_cypher_query(query: &str, field: &str) -> Result<(), SveloError> {
    if query.trim().is_empty() {
        return Err(cfg(field, "query must not be empty"));
    }
    svelo_store::sanitize_query(query, CYPHER_VALIDATE_LIMIT)
        .map_err(|err| cfg(field, &err.to_string()))?;
    Ok(())
}

/// Validate `[review.hotspot_thresholds]`: finite, non-negative, monotonic tiers.
pub(crate) fn validate_hotspot_thresholds(
    thresholds: Option<&HotspotThresholdsConfig>,
) -> Result<(), SveloError> {
    let Some(t) = thresholds else {
        return Ok(());
    };
    for (name, value) in [
        ("critical", t.critical),
        ("high", t.high),
        ("medium", t.medium),
        ("low", t.low),
        ("min_complexity", t.min_complexity),
    ] {
        if !value.is_finite() || value < 0.0 {
            return Err(cfg(
                &format!("review.hotspot_thresholds.{name}"),
                "must be finite and not negative",
            ));
        }
    }
    if t.critical < t.high {
        return Err(cfg("review.hotspot_thresholds", "critical must be >= high"));
    }
    if t.high < t.medium {
        return Err(cfg("review.hotspot_thresholds", "high must be >= medium"));
    }
    if t.medium < t.low {
        return Err(cfg("review.hotspot_thresholds", "medium must be >= low"));
    }
    Ok(())
}

/// Validate `[services]` (`shared_libraries` and `module_mappings`).
pub(crate) fn validate_services_config(services: &ServicesConfig) -> Result<(), SveloError> {
    if services.shared_libraries.len() > MAX_SERVICE_PATTERNS {
        return Err(cfg(
            "services.shared_libraries",
            &format!("at most {MAX_SERVICE_PATTERNS} patterns are allowed"),
        ));
    }
    for (index, pattern) in services.shared_libraries.iter().enumerate() {
        validate_glob_entry(pattern, &format!("services.shared_libraries[{index}]"))?;
    }
    if services.module_mappings.len() > MAX_SERVICE_PATTERNS {
        return Err(cfg(
            "services.module_mappings",
            &format!("at most {MAX_SERVICE_PATTERNS} mappings are allowed"),
        ));
    }
    for (pattern, target) in &services.module_mappings {
        let field = format!("services.module_mappings[{pattern}]");
        validate_glob_entry(pattern, &field)?;
        validate_nonempty_label(target, &field)?;
    }
    Ok(())
}

fn validate_glob_entry(pattern: &str, field: &str) -> Result<(), SveloError> {
    validate_nonempty_label(pattern, field)?;
    globset::Glob::new(pattern).map_err(|err| cfg(field, &err.to_string()))?;
    Ok(())
}

fn validate_nonempty_label(value: &str, field: &str) -> Result<(), SveloError> {
    if value.len() > MAX_PATTERN_BYTES {
        return Err(cfg(
            field,
            &format!("value exceeds {MAX_PATTERN_BYTES} bytes"),
        ));
    }
    if value.trim().is_empty() || value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(cfg(field, "must be nonempty without control characters"));
    }
    Ok(())
}
