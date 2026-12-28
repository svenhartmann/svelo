//! Default values, read from the core types' `Default` impls so they are
//! stated only there.

use serde::Serialize;
use svelo_engine::core::{
    ArchitectureConstraint, ArchitectureDecision, ArchitectureGoal, TargetArchitectureConfig,
};
use svelo_engine::core::{
    Config, CustomRule, CypherRule, DependencyRule, HotspotThresholdsConfig, LayerConfig,
    OwnershipRule,
};
use toml_edit::{DocumentMut, Table};

use super::catalogue::Field;
use super::toml_path::{self, Seg};
use super::value::FieldValue;

/// The default of `field`; `None` for optional fields and for entry
/// fields without a default (they must be written).
pub fn of(field: &Field) -> Option<FieldValue> {
    if field.optional || !field.kind.is_value() {
        return None;
    }
    if matches!(
        field.path,
        "store.rich_sync" | "rules.cypher[].rich_graph" | "architecture.goals[].enforce"
    ) {
        return Some(FieldValue::Bool(false));
    }
    let (scope, rest) = split_scope(field.path);
    let table = scope_defaults(scope)?;
    let segs: Vec<Seg> = rest.split('.').map(|k| Seg::Key(k.into())).collect();
    FieldValue::from_item(field.kind, toml_path::get(&table, &segs)?)
}

/// `layers[].name` → (`layers[]`, `name`); `rules.max_acd` → (``, `rules.max_acd`);
/// `architecture.model.name` → (`architecture.model`, `name`).
fn split_scope(path: &str) -> (&str, &str) {
    if let Some(i) = path.rfind("[].") {
        return (&path[..i + 2], &path[i + 3..]);
    }
    if let Some(rest) = path.strip_prefix("architecture.model.") {
        return ("architecture.model", rest);
    }
    if let Some(rest) = path.strip_prefix("review.hotspot_thresholds.") {
        return ("review.hotspot_thresholds", rest);
    }
    ("", path)
}

/// The serialized default of the struct behind `scope`.
fn scope_defaults(scope: &str) -> Option<Table> {
    match scope {
        "" => table(&Config::default()),
        "layers[]" => table(&LayerConfig::default()),
        "dependency_rules[]" => table(&DependencyRule::default()),
        "ownership_rules[]" => table(&OwnershipRule::default()),
        "rules.custom[]" => table(&CustomRule::default()),
        "rules.cypher[]" => table(&CypherRule::default()),
        "review.hotspot_thresholds" => table(&HotspotThresholdsConfig::default()),
        "architecture.goals[]" => table(&ArchitectureGoal::default()),
        "architecture.constraints[]" => table(&ArchitectureConstraint::default()),
        "architecture.decisions[]" => table(&ArchitectureDecision::default()),
        "architecture.model" => table(&TargetArchitectureConfig::default()),
        // Components and directions have required fields, no defaults.
        _ => None,
    }
}

/// `value` serialized as a TOML table.
pub fn table(value: &impl Serialize) -> Option<Table> {
    let text = toml::to_string(value).ok()?;
    Some(text.parse::<DocumentMut>().ok()?.as_table().clone())
}
