//! The `[project]`, `[modules]`, `[[layers]]`, `[rules]` and `[store]` sections of the configuration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::rules::{CustomRule, CypherRule, PackMappingConfig, PackOverridesConfig};

/// `[project]` — where to look for sources and what to skip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectConfig {
    pub source_roots: Vec<String>,
    /// Globs excluded from the analysis, anchored at the project root; a
    /// matched directory is excluded with everything below it, and a
    /// trailing `/` matches directories only (`crate::Excludes`).
    pub exclude: Vec<String>,
    /// `"auto"` or explicit language ids, e.g. `["ts", "py"]`.
    pub languages: Vec<String>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            source_roots: vec!["src".to_string()],
            exclude: vec![
                "**/tests/**".to_string(),
                "**/*.spec.*".to_string(),
                "**/generated/**".to_string(),
            ],
            languages: vec!["auto".to_string()],
        }
    }
}

/// `[modules]` — the zoom level at which modules are named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModulesConfig {
    /// Default zoom: `app/billing/x.ts` is seen as node `app/billing`.
    pub depth: u32,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self { depth: 2 }
    }
}

/// How a [`LayerConfig`] came to be, deciding the severity of its
/// violations (Kap. 11): declared layers are `Error` gates, derived ones
/// are `Info` hints that never fail `check`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum LayerOrigin {
    /// Written by the user in `svelo.toml`.
    #[default]
    Declared,
    /// Produced by the engine's layer derivation.
    Derived,
}

/// One `[[layers]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayerConfig {
    pub name: String,
    /// Globs matching node names (source-root-relative).
    pub contains: Vec<String>,
    /// Layers this one may depend on; empty means bottom layer.
    pub may_depend_on: Vec<String>,
    /// Set by the engine during the merge (Kap. 11), never parsed from
    /// toml and never serialized back.
    #[serde(default, skip)]
    pub origin: LayerOrigin,
}

/// `[rules]` — cycle policy and quality gates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RulesConfig {
    pub deny_cycles: DenyCycles,
    /// Largest allowed cyclic SCC size; independent of cycle denial and
    /// baselines. `0` and `1` both reject every cyclic SCC (not zero-off).
    pub max_scc_size: u32,
    /// Path of the baseline file.
    pub baseline: String,
    /// Quality gate for average component dependency (including self)
    /// in the configured module view; `0` disables it.
    pub max_acd: f32,
    /// Quality gate for the instability of bottom-layer modules; `0` disables it.
    pub max_instability_core: f32,
    /// Built-in architecture rule packs (`"clean-architecture"`, `"modular-monolith@1"`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
    /// Slot-to-glob overrides for built-in rule packs.
    #[serde(default, skip_serializing_if = "PackMappingConfig::is_empty")]
    pub pack_mapping: PackMappingConfig,
    /// Disable or re-classify individual built-in pack rules.
    #[serde(default, skip_serializing_if = "PackOverridesConfig::is_empty")]
    pub pack_overrides: PackOverridesConfig,
    /// Declarative custom fitness rules (ADR 0032).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<CustomRule>,
    /// Declarative read-only openCypher constraints (ADR 0035).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cypher: Vec<CypherRule>,
}

impl RulesConfig {
    /// Whether any built-in fitness pack, custom fitness rule, or openCypher rule is configured.
    pub fn has_fitness_rules(&self) -> bool {
        !self.packs.is_empty() || !self.custom.is_empty() || !self.cypher.is_empty()
    }

    /// Whether any declarative openCypher constraint is configured.
    pub fn has_cypher_rules(&self) -> bool {
        !self.cypher.is_empty()
    }
}

impl Default for RulesConfig {
    fn default() -> Self {
        Self {
            deny_cycles: DenyCycles::Module,
            max_scc_size: 1,
            baseline: ".svelo/baseline.json".to_string(),
            max_acd: 0.0,
            max_instability_core: 0.0,
            packs: Vec::new(),
            pack_mapping: PackMappingConfig::default(),
            pack_overrides: PackOverridesConfig::default(),
            custom: Vec::new(),
            cypher: Vec::new(),
        }
    }
}

/// The `deny_cycles` policy (Kap. 11).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum DenyCycles {
    /// Cycles between modules are forbidden.
    #[default]
    Module,
    /// Even file-level cycles are forbidden.
    File,
    /// Cycles are allowed.
    Off,
}

/// `[store]` — the graph DB mirror (Kap. 8, feature "db").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StoreConfig {
    /// Path of the graph DB mirror.
    pub db: String,
    /// `true`: every `svelo check` refreshes the DB mirror.
    pub sync_on_check: bool,
    /// `true`: sync the multi-layer graph (files, types, methods, services, tables; ADR 0035).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rich_sync: bool,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            db: ".svelo/graph.db".to_string(),
            sync_on_check: false,
            rich_sync: false,
        }
    }
}

/// `[services]` — shared-library call attribution and logical module mapping (ADR 0035).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServicesConfig {
    /// Service names or path globs of shared libraries whose outgoing service
    /// calls are attributed to their consuming services instead of self-calls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_libraries: Vec<String>,
    /// Glob/pattern to logical service or module name (e.g. `"*.Shared" = "platform"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub module_mappings: BTreeMap<String, String>,
}

impl ServicesConfig {
    pub fn is_empty(&self) -> bool {
        self.shared_libraries.is_empty() && self.module_mappings.is_empty()
    }
}
