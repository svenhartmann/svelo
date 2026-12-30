//! Every field `svelo.toml` accepts, described once: its path, value
//! kind, form group and a short description. Defaults are not repeated
//! here; [`super::defaults`] reads them from `Config::default()`.
//!
//! Paths use `.` between keys and `[]` for "every entry of a table
//! array": `layers[].name`. Concrete paths carry the index:
//! `layers[0].name`. A test probes `svelo_core::Config` with
//! `deny_unknown_fields` so a new config field cannot be forgotten.
//!
//! Group labels and descriptions are English; each is also a template in
//! `ui/texts.slint` with its German text in `lang/de/settings_view.po`
//! (a test of the Settings view checks that none is missing).

/// The form section a field is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Project,
    Modules,
    Layers,
    DependencyRules,
    OwnershipRules,
    Rules,
    Review,
    Performance,
    Architecture,
    Semantic,
    Store,
    Arc42,
    Services,
}

impl Group {
    pub const ALL: [Group; 13] = [
        Group::Project,
        Group::Modules,
        Group::Layers,
        Group::DependencyRules,
        Group::OwnershipRules,
        Group::Rules,
        Group::Review,
        Group::Performance,
        Group::Architecture,
        Group::Semantic,
        Group::Store,
        Group::Arc42,
        Group::Services,
    ];

    /// English heading of the form section.
    pub fn label(self) -> &'static str {
        match self {
            Group::Project => "Project",
            Group::Modules => "Modules",
            Group::Layers => "Layers",
            Group::DependencyRules => "Dependency rules",
            Group::OwnershipRules => "Ownership rules",
            Group::Rules => "Rules and thresholds",
            Group::Review => "Review",
            Group::Performance => "Performance",
            Group::Architecture => "Architecture",
            Group::Semantic => "Semantic analysis",
            Group::Store => "Store",
            Group::Arc42 => "arc42 diagrams",
            Group::Services => "Services",
        }
    }
}

/// The value a field holds in TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// A non-negative integer.
    Int,
    Float,
    Text,
    /// A string from a fixed set.
    Enum(&'static [&'static str]),
    /// A list of strings (globs, paths, names).
    List,
    /// A table of name → number (`review.health_weights`).
    Map,
    /// A table of pattern → name (`services.module_mappings`).
    StringMap,
    /// A table of slot → globs (`rules.pack_mapping`), including optional `pack.slot` keys.
    StringListMap,
    /// A section header such as `[rules]`; its fields are listed separately.
    Table,
    /// A `[[…]]` table array; its entry fields are listed as `path[].field`.
    TableArray,
}

impl Kind {
    /// Whether the field holds a value itself (not a section or array).
    pub fn is_value(self) -> bool {
        !matches!(self, Kind::Table | Kind::TableArray)
    }
}

/// One field of the configuration.
#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub path: &'static str,
    pub kind: Kind,
    pub group: Group,
    /// Absent means "off" or "not set"; there is no default value.
    pub optional: bool,
    pub description: &'static str,
}

/// Config keys the editor does not list because their shape has no field
/// kind: `views.run` holds one table per application with test users and
/// `views.access` maps project-specific names to meanings; both are edited
/// in `svelo.toml` only (ADR 0021, decision 7). `search_quality` and
/// `security` are file-only until dedicated editor controls are added.
#[cfg(test)]
pub const FILE_ONLY: &[&str] = &["views.access", "views.run", "search_quality", "security"];

pub const SEVERITIES: &[&str] = &["error", "warning", "info"];
pub const FITNESS_SEVERITIES: &[&str] = &["error", "warn"];
pub const FITNESS_RULE_KINDS: &[&str] = &[
    "forbid_dependency",
    "allow_only_dependencies",
    "metric",
    "forbid_shared_table",
    "forbid_direct_table_access",
    "forbid_sync_call_from_event_handler",
    "forbid_service_self_call",
    "require_owner",
    "only_depend_on_public_api",
    "naming_convention",
];
pub const METRIC_LEVELS: &[&str] = &["module", "file"];
pub const ON_UNMEASURED: &[&str] = &["report", "fail"];
pub const TABLE_RULE_MODES: &[&str] = &["any", "write"];
pub const DENY_CYCLES: &[&str] = &["module", "file", "off"];
pub const ORPHANS: &[&str] = &["off", "info", "warning", "error"];
/// Spellings of `svelo_core::QualityAttribute` (ISO/IEC 25010).
pub const QUALITY_ATTRIBUTES: &[&str] = &[
    "functional_suitability",
    "performance_efficiency",
    "compatibility",
    "usability",
    "reliability",
    "security",
    "maintainability",
    "portability",
    "safety",
];
/// Spellings of `svelo_core::QualitySubAttribute` (ISO/IEC 25010:2023).
pub const QUALITY_SUB_ATTRIBUTES: &[&str] = &[
    "modularity",
    "reusability",
    "analysability",
    "modifiability",
    "testability",
    "maturity",
    "availability",
    "fault_tolerance",
    "recoverability",
    "operability",
    "confidentiality",
    "integrity",
    "non_repudiation",
    "accountability",
    "authenticity",
    "resistance",
    "time_behaviour",
    "resource_utilization",
    "capacity",
    "co_existence",
    "interoperability",
    "adaptability",
    "installability",
    "replaceability",
    "scalability",
    "fail_safe",
];

const fn f(path: &'static str, kind: Kind, group: Group, description: &'static str) -> Field {
    Field {
        path,
        kind,
        group,
        optional: false,
        description,
    }
}

const fn opt(path: &'static str, kind: Kind, group: Group, description: &'static str) -> Field {
    Field {
        path,
        kind,
        group,
        optional: true,
        description,
    }
}

use Group as G;
use Kind as K;

/// The catalogue, in form order.
pub const FIELDS: &[Field] = &[
    // Project
    f(
        "project",
        K::Table,
        G::Project,
        "Where to look for sources and what to skip. Derived from the project when not written.",
    ),
    f(
        "project.source_roots",
        K::List,
        G::Project,
        "Directories holding the sources, relative to the project root.",
    ),
    f(
        "project.exclude",
        K::List,
        G::Project,
        "Globs excluded from the analysis. An explicit list replaces the defaults.",
    ),
    f(
        "project.languages",
        K::List,
        G::Project,
        "\"auto\" or explicit language ids, e.g. ts, py, rs, java, cs, php, go, kt.",
    ),
    // Modules
    f(
        "modules",
        K::Table,
        G::Modules,
        "The zoom level at which modules are named.",
    ),
    f(
        "modules.depth",
        K::Int,
        G::Modules,
        "Module depth: with 2, app/billing/x.ts is seen as module app/billing. Derived when not written.",
    ),
    // Layers
    f(
        "derive_layers",
        K::Bool,
        G::Layers,
        "Derive layers from the dependency ranking; off keeps only the declared layers.",
    ),
    f(
        "layers",
        K::TableArray,
        G::Layers,
        "Declared layers; a declared layer wins over a derived one of the same name.",
    ),
    f("layers[].name", K::Text, G::Layers, "Unique layer name."),
    f(
        "layers[].contains",
        K::List,
        G::Layers,
        "Globs matching module names (source-root-relative).",
    ),
    f(
        "layers[].may_depend_on",
        K::List,
        G::Layers,
        "Layers this one may depend on; empty means bottom layer.",
    ),
    // Dependency rules
    f(
        "dependency_rules",
        K::TableArray,
        G::DependencyRules,
        "Forbidden dependency directions between source modules.",
    ),
    f(
        "dependency_rules[].name",
        K::Text,
        G::DependencyRules,
        "Unique rule name.",
    ),
    f(
        "dependency_rules[].from",
        K::List,
        G::DependencyRules,
        "Globs over source module names the rule applies to, independent of the view depth.",
    ),
    f(
        "dependency_rules[].to",
        K::List,
        G::DependencyRules,
        "Globs over the forbidden targets.",
    ),
    f(
        "dependency_rules[].severity",
        K::Enum(SEVERITIES),
        G::DependencyRules,
        "Severity of a violation; error fails the check.",
    ),
    f(
        "dependency_rules[].message",
        K::Text,
        G::DependencyRules,
        "Explanation shown with each violation.",
    ),
    // Ownership rules
    f(
        "ownership_rules",
        K::TableArray,
        G::OwnershipRules,
        "Forbidden dependency directions between CODEOWNERS owners.",
    ),
    f(
        "ownership_rules[].from",
        K::Text,
        G::OwnershipRules,
        "Exact CODEOWNERS token of the depending side, e.g. @example/frontend.",
    ),
    f(
        "ownership_rules[].to",
        K::Text,
        G::OwnershipRules,
        "Exact CODEOWNERS token of the forbidden target.",
    ),
    f(
        "ownership_rules[].severity",
        K::Enum(SEVERITIES),
        G::OwnershipRules,
        "Severity of a violation; error fails the check.",
    ),
    f(
        "ownership_rules[].message",
        K::Text,
        G::OwnershipRules,
        "Explanation shown with each violation.",
    ),
    // Rules and thresholds
    f(
        "rules",
        K::Table,
        G::Rules,
        "Cycle policy and quality gates.",
    ),
    f(
        "rules.deny_cycles",
        K::Enum(DENY_CYCLES),
        G::Rules,
        "Forbid cycles between modules, even between files, or allow them.",
    ),
    f(
        "rules.max_scc_size",
        K::Int,
        G::Rules,
        "Largest allowed cycle group; 0 and 1 both reject every cycle.",
    ),
    f(
        "rules.baseline",
        K::Text,
        G::Rules,
        "Path of the baseline file with accepted cycles.",
    ),
    f(
        "rules.max_acd",
        K::Float,
        G::Rules,
        "Gate for the average component dependency of the module view; 0 disables it.",
    ),
    f(
        "rules.max_instability_core",
        K::Float,
        G::Rules,
        "Gate for the instability (0 to 1) of bottom-layer modules; 0 disables it.",
    ),
    opt(
        "rules.packs",
        K::List,
        G::Rules,
        "Built-in fitness rule packs to enable, e.g. clean-architecture, hexagonal, modular-monolith, microservice-autonomy or ddd-boundaries.",
    ),
    opt(
        "rules.pack_mapping",
        K::StringListMap,
        G::Rules,
        "Slot-to-glob overrides for built-in packs (slot = glob1, glob2 or pack.slot = glob1, glob2).",
    ),
    f(
        "rules.pack_overrides",
        K::Table,
        G::Rules,
        "Disable or reclassify individual built-in pack rules.",
    ),
    opt(
        "rules.pack_overrides.disabled",
        K::List,
        G::Rules,
        "Built-in pack rule ids to disable.",
    ),
    opt(
        "rules.pack_overrides.warn",
        K::List,
        G::Rules,
        "Built-in pack rule ids downgraded to warnings.",
    ),
    opt(
        "rules.pack_overrides.error",
        K::List,
        G::Rules,
        "Built-in pack rule ids upgraded to errors.",
    ),
    f(
        "rules.custom",
        K::TableArray,
        G::Rules,
        "Project-specific declarative fitness rules.",
    ),
    f(
        "rules.custom[].id",
        K::Text,
        G::Rules,
        "Unique fitness rule id (lowercase letters, digits, hyphen, underscore).",
    ),
    opt(
        "rules.custom[].kind",
        K::Enum(FITNESS_RULE_KINDS),
        G::Rules,
        "Kind of fitness check this rule performs.",
    ),
    f(
        "rules.custom[].severity",
        K::Enum(FITNESS_SEVERITIES),
        G::Rules,
        "Severity of a fitness violation; error fails the check.",
    ),
    opt(
        "rules.custom[].message",
        K::Text,
        G::Rules,
        "Custom message reported with each fitness violation.",
    ),
    opt(
        "rules.custom[].from",
        K::List,
        G::Rules,
        "Source selectors (path, layer, owner or service) the rule applies to.",
    ),
    opt(
        "rules.custom[].to",
        K::List,
        G::Rules,
        "Target selectors for dependency rules.",
    ),
    opt(
        "rules.custom[].scope",
        K::List,
        G::Rules,
        "Scope selectors for metric, naming, ownership or table rules.",
    ),
    opt(
        "rules.custom[].unless",
        K::List,
        G::Rules,
        "Exceptions: \"from -> to\" for edge rules, or matching selectors.",
    ),
    opt(
        "rules.custom[].modules",
        K::List,
        G::Rules,
        "Module root globs for public-API encapsulation rules.",
    ),
    opt(
        "rules.custom[].public_api",
        K::List,
        G::Rules,
        "Globs relative to each module root that form its public API.",
    ),
    opt(
        "rules.custom[].must_match",
        K::List,
        G::Rules,
        "Globs that every file in scope must match.",
    ),
    opt(
        "rules.custom[].must_not_match",
        K::List,
        G::Rules,
        "Globs that no file in scope may match.",
    ),
    opt(
        "rules.custom[].level",
        K::Enum(METRIC_LEVELS),
        G::Rules,
        "Evaluation granularity for fan-in and fan-out rules (module or file).",
    ),
    opt(
        "rules.custom[].max_lcom4",
        K::Int,
        G::Rules,
        "Maximum allowed LCOM4 cohesion value per class.",
    ),
    opt(
        "rules.custom[].max_cbo",
        K::Int,
        G::Rules,
        "Maximum allowed coupling between objects (CBO) per class.",
    ),
    opt(
        "rules.custom[].max_wmc",
        K::Int,
        G::Rules,
        "Maximum allowed weighted methods per class (WMC).",
    ),
    opt(
        "rules.custom[].max_fan_in",
        K::Int,
        G::Rules,
        "Maximum allowed incoming dependencies per module or file.",
    ),
    opt(
        "rules.custom[].max_fan_out",
        K::Int,
        G::Rules,
        "Maximum allowed outgoing dependencies per module or file.",
    ),
    opt(
        "rules.custom[].max_file_lines",
        K::Int,
        G::Rules,
        "Maximum allowed line count per file in scope.",
    ),
    opt(
        "rules.custom[].on_unmeasured",
        K::Enum(ON_UNMEASURED),
        G::Rules,
        "How to handle unavailable compiler or CODEOWNERS evidence: report or fail.",
    ),
    opt(
        "rules.custom[].access_mode",
        K::Enum(TABLE_RULE_MODES),
        G::Rules,
        "Table access mode checked by table rules: any or write.",
    ),
    opt(
        "rules.custom[].unless_contracted",
        K::Bool,
        G::Rules,
        "Exempt shared tables covered by an active ODCS data contract.",
    ),
    f(
        "rules.cypher",
        K::TableArray,
        G::Rules,
        "Project-specific read-only openCypher graph constraints.",
    ),
    f(
        "rules.cypher[].id",
        K::Text,
        G::Rules,
        "Unique Cypher rule id (lowercase letters, digits, hyphen, underscore).",
    ),
    f(
        "rules.cypher[].severity",
        K::Enum(FITNESS_SEVERITIES),
        G::Rules,
        "Severity of a Cypher constraint violation; error fails the check.",
    ),
    opt(
        "rules.cypher[].message",
        K::Text,
        G::Rules,
        "Custom message reported with each Cypher constraint violation.",
    ),
    f(
        "rules.cypher[].query",
        K::Text,
        G::Rules,
        "Read-only openCypher query; each returned row produces a finding.",
    ),
    f(
        "rules.cypher[].rich_graph",
        K::Bool,
        G::Rules,
        "Sync the multi-layer graph (files, types, methods, services, tables) before running this query.",
    ),
    opt(
        "rules.cypher[].on_unmeasured",
        K::Enum(ON_UNMEASURED),
        G::Rules,
        "How to handle slim builds without graph database support: report or fail.",
    ),
    f(
        "licenses",
        K::Table,
        G::Rules,
        "Licence policy for third-party dependencies; checked by svelo check (ADR 0016).",
    ),
    f(
        "licenses.allow",
        K::List,
        G::Rules,
        "Allowed SPDX licence ids; when set, every other stated licence is a violation.",
    ),
    f(
        "licenses.deny",
        K::List,
        G::Rules,
        "SPDX licence ids that are always a violation, even when also allowed.",
    ),
    f(
        "licenses.unknown",
        K::Enum(&["allow", "deny"]),
        G::Rules,
        "Whether a dependency whose files state no licence is a violation (deny) or only reported (allow).",
    ),
    // Views
    f(
        "views",
        K::Table,
        G::Rules,
        "Conventions for the UI-flow and domain views; checked by svelo check (ADR 0021, 0022).",
    ),
    f(
        "views.conventions",
        K::List,
        G::Rules,
        "Convention rules to check, e.g. navigation_literal, endpoint_access_declared or screen_access_declared; empty checks nothing.",
    ),
    f(
        "views.backends",
        K::List,
        G::Rules,
        "Other repositories whose HTTP endpoints join the actions of this one, as paths relative to the project root or absolute.",
    ),
    f(
        "views.access_layers",
        K::Table,
        G::Rules,
        "Which layers the access-layers view shows.",
    ),
    f(
        "views.access_layers.show_unguarded",
        K::Bool,
        G::Rules,
        "Show layers without a check of their own (default true).",
    ),
    // Review
    f(
        "review",
        K::Table,
        G::Review,
        "Review settings and key-figure gates.",
    ),
    f(
        "review.git_since",
        K::Text,
        G::Review,
        "History window for change counts: a date (2026-01-31) or e.g. 180.days.",
    ),
    f(
        "review.entry_points",
        K::List,
        G::Review,
        "Globs of entry files that are never orphan candidates.",
    ),
    f(
        "review.orphans",
        K::Enum(ORPHANS),
        G::Review,
        "Opt-in file-level orphan gate; a candidate is not proof of dead code.",
    ),
    opt(
        "review.health_weights",
        K::Map,
        G::Review,
        "Weights of the health index parts (name = weight); unlisted parts weigh 1.",
    ),
    opt(
        "review.max_sdp_violations",
        K::Int,
        G::Review,
        "Gate: maximum number of stable-dependencies violations; absent = off.",
    ),
    opt(
        "review.max_tangledness",
        K::Float,
        G::Review,
        "Gate: maximum share (0 to 1) of modules in cycles; absent = off.",
    ),
    opt(
        "review.max_propagation_cost",
        K::Float,
        G::Review,
        "Gate: maximum propagation cost (0 to 1) of a cycle group; absent = off.",
    ),
    f(
        "review.adr_required_on_accept_risk",
        K::Bool,
        G::Review,
        "Accept-risk review decisions must link an ADR.",
    ),
    opt(
        "review.hotspot_thresholds",
        K::Table,
        G::Review,
        "Severity tiers and 5D archetype thresholds for hotspot profiles.",
    ),
    f(
        "review.hotspot_thresholds.critical",
        K::Float,
        G::Review,
        "Composite score threshold for critical hotspot severity.",
    ),
    f(
        "review.hotspot_thresholds.high",
        K::Float,
        G::Review,
        "Composite score threshold for high hotspot severity.",
    ),
    f(
        "review.hotspot_thresholds.medium",
        K::Float,
        G::Review,
        "Composite score threshold for medium hotspot severity.",
    ),
    f(
        "review.hotspot_thresholds.low",
        K::Float,
        G::Review,
        "Composite score threshold for low hotspot severity.",
    ),
    f(
        "review.hotspot_thresholds.min_complexity",
        K::Float,
        G::Review,
        "Minimum complexity score to qualify as high complexity.",
    ),
    f(
        "review.hotspot_thresholds.min_lines",
        K::Int,
        G::Review,
        "Minimum source line count (LOC) to qualify as a large module.",
    ),
    f(
        "review.hotspot_thresholds.min_churn",
        K::Int,
        G::Review,
        "Minimum commit touches within the Git window to qualify as high churn.",
    ),
    f(
        "review.hotspot_thresholds.min_active_days",
        K::Int,
        G::Review,
        "Minimum active span in days between first and last commit for chronic hotspots.",
    ),
    f(
        "review.hotspot_thresholds.max_bus_factor",
        K::Int,
        G::Review,
        "Maximum bus-factor-50 author count to flag a bus-factor risk.",
    ),
    // Performance
    f(
        "performance",
        K::Table,
        G::Performance,
        "Structural performance hints.",
    ),
    f(
        "performance.heavy_imports",
        K::List,
        G::Performance,
        "External module prefixes flagged for review, not measured costs.",
    ),
    f(
        "performance.min_barrel_exports",
        K::Int,
        G::Performance,
        "Re-exports from which a file counts as a barrel; at least 1.",
    ),
    f(
        "performance.min_barrel_ratio",
        K::Float,
        G::Performance,
        "Share (0 to 1) of re-exporting lines from which a file counts as a barrel.",
    ),
    f(
        "runtime",
        K::Table,
        G::Performance,
        "Thresholds of the runtime findings from recorded traces.",
    ),
    f(
        "runtime.n_plus_one_min_calls",
        K::Int,
        G::Performance,
        "Calls of one statement from one call site within one request that count as N+1; at least 2.",
    ),
    f(
        "runtime.chatty_endpoint_db_calls",
        K::Float,
        G::Performance,
        "Database calls per request (95th percentile) from which an endpoint counts as chatty.",
    ),
    f(
        "runtime.slow_statement_ms",
        K::Float,
        G::Performance,
        "Execution time in ms (95th percentile) from which a statement counts as slow.",
    ),
    // Architecture
    f(
        "architecture",
        K::Table,
        G::Architecture,
        "Explicit organization intent: goals, constraints, decisions, target model.",
    ),
    opt(
        "architecture.adr_dir",
        K::Text,
        G::Architecture,
        "Directory containing ADR Markdown files, relative to the project root.",
    ),
    f(
        "architecture.goals",
        K::TableArray,
        G::Architecture,
        "Quality goals of the organization.",
    ),
    f(
        "architecture.goals[].name",
        K::Text,
        G::Architecture,
        "Unique goal name.",
    ),
    f(
        "architecture.goals[].priority",
        K::Text,
        G::Architecture,
        "The organization's own priority wording; empty means unspecified.",
    ),
    f(
        "architecture.goals[].rationale",
        K::Text,
        G::Architecture,
        "Why the goal matters.",
    ),
    f(
        "architecture.goals[].attribute",
        K::Enum(QUALITY_ATTRIBUTES),
        G::Architecture,
        "ISO/IEC 25010 characteristic the goal addresses; empty leaves the goal unclassified.",
    ),
    opt(
        "architecture.goals[].sub_attribute",
        K::Enum(QUALITY_SUB_ATTRIBUTES),
        G::Architecture,
        "ISO/IEC 25010 sub-characteristic; must belong to the selected quality attribute.",
    ),
    f(
        "architecture.goals[].scope",
        K::List,
        G::Architecture,
        "Node-name globs the goal covers; empty means the whole system.",
    ),
    f(
        "architecture.goals[].scenario",
        K::Text,
        G::Architecture,
        "Quality scenario: stimulus, response and measure.",
    ),
    f(
        "architecture.goals[].enforce",
        K::Bool,
        G::Architecture,
        "Fail svelo check when a quantitative threshold of this goal is breached.",
    ),
    f(
        "architecture.goals[].thresholds",
        K::Table,
        G::Architecture,
        "Quantitative limits evaluated against collected evidence for this goal.",
    ),
    opt(
        "architecture.goals[].thresholds.max_findings",
        K::Int,
        G::Architecture,
        "Maximum number of findings matching this goal.",
    ),
    opt(
        "architecture.goals[].thresholds.max_failed_tests",
        K::Int,
        G::Architecture,
        "Maximum number of failed tests from imported test reports.",
    ),
    opt(
        "architecture.goals[].thresholds.max_flaky_test_percent",
        K::Float,
        G::Architecture,
        "Maximum percentage (0 to 100) of flaky test groups.",
    ),
    opt(
        "architecture.goals[].thresholds.min_coverage_percent",
        K::Float,
        G::Architecture,
        "Minimum line coverage percentage (0 to 100) from imported coverage reports.",
    ),
    opt(
        "architecture.goals[].thresholds.min_mutation_killed_percent",
        K::Float,
        G::Architecture,
        "Minimum killed mutation percentage (0 to 100) from imported mutation reports.",
    ),
    opt(
        "architecture.goals[].thresholds.max_p95_latency_ms",
        K::Float,
        G::Architecture,
        "Maximum 95th-percentile latency in milliseconds from recorded traces.",
    ),
    opt(
        "architecture.goals[].thresholds.max_n_plus_one",
        K::Int,
        G::Architecture,
        "Maximum number of detected N+1 database access patterns.",
    ),
    opt(
        "architecture.goals[].thresholds.max_breaking_changes",
        K::Int,
        G::Architecture,
        "Maximum number of breaking API or data contract changes.",
    ),
    opt(
        "architecture.goals[].thresholds.max_propagation_cost",
        K::Float,
        G::Architecture,
        "Maximum structural propagation cost (0 to 1) in scope.",
    ),
    opt(
        "architecture.goals[].thresholds.max_tangledness",
        K::Float,
        G::Architecture,
        "Maximum share (0 to 1) of modules in cycles in scope.",
    ),
    opt(
        "architecture.goals[].thresholds.max_bus_factor_1_hotspots",
        K::Int,
        G::Architecture,
        "Maximum number of hotspots with a bus factor of 1.",
    ),
    opt(
        "architecture.goals[].thresholds.max_unpinned_images",
        K::Int,
        G::Architecture,
        "Maximum number of container images without an explicit digest or pinned version.",
    ),
    f(
        "architecture.constraints",
        K::TableArray,
        G::Architecture,
        "Constraints the architecture must respect.",
    ),
    f(
        "architecture.constraints[].name",
        K::Text,
        G::Architecture,
        "Unique constraint name.",
    ),
    f(
        "architecture.constraints[].rationale",
        K::Text,
        G::Architecture,
        "The contract or other evidence behind it.",
    ),
    f(
        "architecture.decisions",
        K::TableArray,
        G::Architecture,
        "Recorded architecture decisions.",
    ),
    f(
        "architecture.decisions[].id",
        K::Text,
        G::Architecture,
        "Unique decision id, e.g. ADR-1.",
    ),
    f(
        "architecture.decisions[].title",
        K::Text,
        G::Architecture,
        "Decision title.",
    ),
    f(
        "architecture.decisions[].status",
        K::Text,
        G::Architecture,
        "User-supplied status, e.g. proposed, accepted, superseded.",
    ),
    f(
        "architecture.decisions[].chosen_option",
        K::Text,
        G::Architecture,
        "The chosen alternative.",
    ),
    f(
        "architecture.decisions[].alternatives",
        K::List,
        G::Architecture,
        "Other options considered.",
    ),
    f(
        "architecture.decisions[].trade_offs",
        K::List,
        G::Architecture,
        "Explicitly accepted disadvantages.",
    ),
    f(
        "architecture.decisions[].links",
        K::List,
        G::Architecture,
        "References; never followed automatically.",
    ),
    f(
        "architecture.decisions[].guards",
        K::List,
        G::Architecture,
        "Declarative guard references checked for ADR drift: layer:<name>, dep:<name>, rule:<id> or cypher:<id>.",
    ),
    opt(
        "architecture.model",
        K::Table,
        G::Architecture,
        "Target architecture: logical components and their allowed directions.",
    ),
    f(
        "architecture.model.name",
        K::Text,
        G::Architecture,
        "Name of the target architecture.",
    ),
    f(
        "architecture.model.severity",
        K::Enum(SEVERITIES),
        G::Architecture,
        "Severity of a forbidden component dependency.",
    ),
    f(
        "architecture.model.require_assignment",
        K::Bool,
        G::Architecture,
        "Every source module must belong to a component.",
    ),
    f(
        "architecture.model.components",
        K::TableArray,
        G::Architecture,
        "Logical components, assigned from source module names.",
    ),
    f(
        "architecture.model.components[].name",
        K::Text,
        G::Architecture,
        "Component name.",
    ),
    f(
        "architecture.model.components[].include",
        K::List,
        G::Architecture,
        "Globs of the source modules in this component.",
    ),
    opt(
        "architecture.model.components[].public",
        K::List,
        G::Architecture,
        "Globs other components may use; absent = all, empty = none.",
    ),
    opt(
        "architecture.model.components[].max_incoming_components",
        K::Int,
        G::Architecture,
        "Maximum number of components depending on this one.",
    ),
    opt(
        "architecture.model.components[].max_outgoing_components",
        K::Int,
        G::Architecture,
        "Maximum number of components this one depends on.",
    ),
    f(
        "architecture.model.allowed_dependencies",
        K::TableArray,
        G::Architecture,
        "Allowed directions between components; all others are denied.",
    ),
    f(
        "architecture.model.allowed_dependencies[].from",
        K::Text,
        G::Architecture,
        "Depending component.",
    ),
    f(
        "architecture.model.allowed_dependencies[].to",
        K::Text,
        G::Architecture,
        "Component it may depend on.",
    ),
    f(
        "architecture.asyncapi",
        K::List,
        G::Architecture,
        "Extra local AsyncAPI documents; root asyncapi files are read anyway.",
    ),
    // Semantic analysis
    f(
        "semantic",
        K::Table,
        G::Semantic,
        "Compiler-backed call analysis.",
    ),
    f(
        "semantic.java",
        K::Table,
        G::Semantic,
        "Java compiler settings.",
    ),
    opt(
        "semantic.java.release",
        K::Int,
        G::Semantic,
        "Java release (at least 6); otherwise build metadata, then the running JDK.",
    ),
    f(
        "semantic.java.classpath",
        K::List,
        G::Semantic,
        "Existing jars or class directories, relative to the project root.",
    ),
    f(
        "semantic.csharp",
        K::Table,
        G::Semantic,
        "C# compiler settings.",
    ),
    opt(
        "semantic.csharp.project",
        K::Text,
        G::Semantic,
        "Project file to analyze, e.g. src/App/App.csproj.",
    ),
    f(
        "semantic.csharp.configuration",
        K::Text,
        G::Semantic,
        "Build configuration.",
    ),
    opt(
        "semantic.csharp.target_framework",
        K::Text,
        G::Semantic,
        "Target framework of a multi-target project, e.g. net8.0.",
    ),
    f(
        "semantic.typescript",
        K::Table,
        G::Semantic,
        "TypeScript compiler settings.",
    ),
    opt(
        "semantic.typescript.project",
        K::Text,
        G::Semantic,
        "Existing tsconfig; defaults to the root tsconfig.json.",
    ),
    opt(
        "semantic.typescript.compiler",
        K::Text,
        G::Semantic,
        "Installed typescript/lib/typescript.js; never downloaded.",
    ),
    // Store
    f("store", K::Table, G::Store, "The graph database mirror."),
    f("store.db", K::Text, G::Store, "Path of the graph database."),
    f(
        "store.sync_on_check",
        K::Bool,
        G::Store,
        "Refresh the database on every check.",
    ),
    f(
        "store.rich_sync",
        K::Bool,
        G::Store,
        "Synchronize the multi-layer graph (files, types, methods, services, tables) on db sync.",
    ),
    // arc42 (ADR 0006)
    f(
        "arc42",
        K::Table,
        G::Arc42,
        "Which derived diagrams the arc42 document shows.",
    ),
    f(
        "arc42.diagram_format",
        K::Enum(DIAGRAM_FORMATS),
        G::Arc42,
        "Text format of the diagrams written into arc42.md.",
    ),
    f(
        "arc42.hidden_diagrams",
        K::List,
        G::Arc42,
        "Diagram ids left out of the document; all others are shown.",
    ),
    f(
        "arc42.shown_diagrams",
        K::List,
        G::Arc42,
        "Package map levels put into the document, as map@package.",
    ),
    // Services (ADR 0035)
    f(
        "services",
        K::Table,
        G::Services,
        "Shared-library call attribution and logical service module mappings.",
    ),
    opt(
        "services.shared_libraries",
        K::List,
        G::Services,
        "Service names or path globs of shared libraries attributed to consuming services.",
    ),
    opt(
        "services.module_mappings",
        K::StringMap,
        G::Services,
        "Pattern-to-service mappings (pattern = service, e.g. *.Shared = platform).",
    ),
];

const DIAGRAM_FORMATS: &[&str] = &["mermaid", "plantuml"];

/// The field of a pattern (`layers[].name`) or concrete path
/// (`layers[3].name`).
pub fn field(path: &str) -> Option<&'static Field> {
    let pattern = pattern_of(path);
    FIELDS.iter().find(|f| f.path == pattern)
}

/// The catalogue field an error path belongs to: the path itself or the
/// nearest enclosing field (`layers[0].contains[1]` → `layers[].contains`,
/// `review.health_weights[hubs]` → `review.health_weights`).
pub fn resolve(path: &str) -> Option<&'static Field> {
    let mut pattern = pattern_of(path);
    loop {
        if let Some(found) = FIELDS.iter().find(|f| f.path == pattern) {
            return Some(found);
        }
        let cut = pattern.rfind(['.', '['])?;
        pattern.truncate(cut);
    }
}

/// `layers[3].contains[0]` → `layers[].contains[]`.
pub fn pattern_of(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_index = false;
    for c in path.chars() {
        match c {
            '[' if !in_index => {
                in_index = true;
                out.push('[');
            }
            ']' => {
                in_index = false;
                out.push(']');
            }
            _ if in_index => {}
            c => out.push(c),
        }
    }
    out
}

/// The fields directly inside `scope` (`""` for the root, `rules`,
/// `layers[]`), in catalogue order.
pub fn children(scope: &str) -> impl Iterator<Item = &'static Field> + '_ {
    FIELDS.iter().filter(move |f| parent_of(f.path) == scope)
}

/// `layers[].name` → `layers[]`, `rules.max_acd` → `rules`, `rules` → ``.
pub fn parent_of(path: &str) -> &str {
    path.rfind('.').map_or("", |i| &path[..i])
}

#[cfg(test)]
mod tests {
    use super::{FILE_ONLY, QUALITY_ATTRIBUTES, QUALITY_SUB_ATTRIBUTES, field};

    #[test]
    fn catalogue_lists_safety_and_exposes_new_goal_fields() {
        assert!(QUALITY_ATTRIBUTES.contains(&"safety"));
        for classic in [
            "functional_suitability",
            "performance_efficiency",
            "compatibility",
            "usability",
            "reliability",
            "security",
            "maintainability",
            "portability",
        ] {
            assert!(QUALITY_ATTRIBUTES.contains(&classic), "missing {classic}");
        }
        assert_eq!(QUALITY_SUB_ATTRIBUTES.len(), 26);
        for moved in [
            "architecture.goals[].sub_attribute",
            "architecture.goals[].enforce",
            "architecture.goals[].thresholds",
        ] {
            assert!(!FILE_ONLY.contains(&moved), "still FILE_ONLY: {moved}");
            assert!(field(moved).is_some(), "missing in FIELDS: {moved}");
        }
    }
}
