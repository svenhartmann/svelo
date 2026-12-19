//! Explicit forbidden dependency, ownership, and declarative fitness rules (ADR 0032).

use std::collections::BTreeMap;
use std::fmt;

use crate::model::Severity;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DependencyRule {
    pub name: String,
    /// Globs over normalized source node names, independent of view depth.
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub severity: Severity,
    pub message: String,
}

impl Default for DependencyRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            from: vec![],
            to: vec![],
            severity: Severity::Error,
            message: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OwnershipRule {
    /// Exact CODEOWNERS tokens, such as `@example/frontend`.
    pub from: String,
    pub to: String,
    pub severity: Severity,
    pub message: String,
}

impl Default for OwnershipRule {
    fn default() -> Self {
        Self {
            from: String::new(),
            to: String::new(),
            severity: Severity::Error,
            message: String::new(),
        }
    }
}

/// Accepts either a single TOML string (`scope = "domain/**"`) or a string array
/// (`scope = ["domain/**", "core/**"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct StringOrList(pub Vec<String>);

impl StringOrList {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }
}

impl From<Vec<String>> for StringOrList {
    fn from(values: Vec<String>) -> Self {
        Self(values)
    }
}

impl From<&[&str]> for StringOrList {
    fn from(values: &[&str]) -> Self {
        Self(values.iter().map(|s| (*s).to_string()).collect())
    }
}

impl From<&str> for StringOrList {
    fn from(value: &str) -> Self {
        Self(vec![value.to_string()])
    }
}

impl<'de> Deserialize<'de> for StringOrList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StringOrListVisitor;

        impl<'de> Visitor<'de> for StringOrListVisitor {
            type Value = StringOrList;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or a list of strings")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StringOrList(vec![v.to_string()]))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StringOrList(vec![v]))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<String>()? {
                    items.push(item);
                }
                Ok(StringOrList(items))
            }
        }

        deserializer.deserialize_any(StringOrListVisitor)
    }
}

/// Severity of a declarative fitness rule (`"error"` fails `check`; `"warn"` reports).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum FitnessSeverity {
    #[default]
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "warn", alias = "warning")]
    Warn,
}

impl FitnessSeverity {
    pub fn to_severity(self) -> Severity {
        match self {
            Self::Error => Severity::Error,
            Self::Warn => Severity::Warning,
        }
    }
}

impl From<FitnessSeverity> for Severity {
    fn from(value: FitnessSeverity) -> Self {
        value.to_severity()
    }
}

/// Behavior when required external evidence (compiler metrics or CODEOWNERS) is unavailable.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum OnUnmeasured {
    #[default]
    Report,
    Fail,
}

impl OnUnmeasured {
    pub fn severity(self) -> Severity {
        match self {
            Self::Report => Severity::Info,
            Self::Fail => Severity::Error,
        }
    }
}

/// Table access mode for `forbid_shared_table` and `forbid_direct_table_access`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum TableRuleMode {
    #[default]
    Any,
    Write,
}

/// Evaluation granularity for `max_fan_in` and `max_fan_out` metric rules.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum MetricLevel {
    #[default]
    Module,
    File,
}

/// Declarative fitness rule kinds (ADR 0032, ADR 0035).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitnessRuleKind {
    ForbidDependency,
    AllowOnlyDependencies,
    Metric,
    ForbidSharedTable,
    ForbidDirectTableAccess,
    ForbidSyncCallFromEventHandler,
    ForbidServiceSelfCall,
    RequireOwner,
    OnlyDependOnPublicApi,
    NamingConvention,
}

impl FitnessRuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ForbidDependency => "forbid_dependency",
            Self::AllowOnlyDependencies => "allow_only_dependencies",
            Self::Metric => "metric",
            Self::ForbidSharedTable => "forbid_shared_table",
            Self::ForbidDirectTableAccess => "forbid_direct_table_access",
            Self::ForbidSyncCallFromEventHandler => "forbid_sync_call_from_event_handler",
            Self::ForbidServiceSelfCall => "forbid_service_self_call",
            Self::RequireOwner => "require_owner",
            Self::OnlyDependOnPublicApi => "only_depend_on_public_api",
            Self::NamingConvention => "naming_convention",
        }
    }
}

/// One `[[rules.cypher]]` declarative read-only openCypher constraint (ADR 0035).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CypherRule {
    pub id: String,
    pub severity: FitnessSeverity,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rich_graph: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_unmeasured: Option<OnUnmeasured>,
}

/// One `[[rules.custom]]` declarative fitness rule (or an expanded built-in pack rule).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomRule {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<FitnessRuleKind>,
    pub severity: FitnessSeverity,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unless: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modules: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_api: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub must_match: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub must_not_match: Option<StringOrList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<MetricLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_lcom4: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cbo: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_wmc: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fan_in: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fan_out: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_file_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_unmeasured: Option<OnUnmeasured>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_mode: Option<TableRuleMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unless_contracted: Option<bool>,
}

/// `[rules.pack_mapping]` — global slot globs plus optional `[rules.pack_mapping.<pack>]`
/// pack-scoped slot overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackMappingConfig {
    pub global: BTreeMap<String, StringOrList>,
    pub per_pack: BTreeMap<String, BTreeMap<String, StringOrList>>,
}

impl PackMappingConfig {
    pub fn is_empty(&self) -> bool {
        self.global.is_empty() && self.per_pack.is_empty()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PackMappingValue {
    Global(StringOrList),
    PerPack(BTreeMap<String, StringOrList>),
}

impl Serialize for PackMappingConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.global.len() + self.per_pack.len()))?;
        // Emit scalar/array entries before sub-tables so TOML serialization stays valid.
        for (slot, patterns) in &self.global {
            map.serialize_entry(slot, patterns)?;
        }
        for (pack, slots) in &self.per_pack {
            map.serialize_entry(pack, slots)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for PackMappingConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PackMappingVisitor;

        impl<'de> Visitor<'de> for PackMappingVisitor {
            type Value = PackMappingConfig;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a table of slot mappings and optional per-pack sub-tables")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut config = PackMappingConfig::default();
                while let Some((key, value)) = map.next_entry::<String, PackMappingValue>()? {
                    match value {
                        PackMappingValue::Global(patterns) => {
                            config.global.insert(key, patterns);
                        }
                        PackMappingValue::PerPack(slots) => {
                            config.per_pack.insert(key, slots);
                        }
                    }
                }
                Ok(config)
            }
        }

        deserializer.deserialize_map(PackMappingVisitor)
    }
}

/// `[rules.pack_overrides]` — disable or re-classify individual built-in pack rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PackOverridesConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warn: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub error: Vec<String>,
}

impl PackOverridesConfig {
    pub fn is_empty(&self) -> bool {
        self.disabled.is_empty() && self.warn.is_empty() && self.error.is_empty()
    }
}
