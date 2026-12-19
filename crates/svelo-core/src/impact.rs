//! Cross-layer impact analysis data model and target grammar (ADR 0028).
//!
//! Pure L0 vocabulary: serializable report types, seven ordered architectural
//! layers, edge provenance, honest coverage gaps, and canonical target parsing.
use crate::model::SveloError;
use crate::ui_flow::normalize_path_pattern;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path};

pub const IMPACT_SCHEMA_VERSION: u32 = 1;
pub const MAX_TARGET_BYTES: usize = 1024;
pub const MAX_EXPLICIT_TARGETS: usize = 16;
pub const MAX_IMPACT_DEPTH: usize = 8;
pub const DEFAULT_IMPACT_DEPTH: usize = 4;
pub const MAX_IMPACT_NODES: usize = 2000;
pub const DEFAULT_IMPACT_NODES: usize = 500;
pub const MAX_IMPACT_EDGES: usize = 10_000;
pub const DEFAULT_IMPACT_EDGES: usize = 2000;
pub const MAX_EVIDENCE_PER_EDGE: usize = 3;

/// Seven ordered architectural layers covered by cross-layer impact analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactLayer {
    Data,
    Code,
    Domain,
    Service,
    Contract,
    Ui,
    Test,
}

impl ImpactLayer {
    pub const ALL: [Self; 7] = [
        Self::Data,
        Self::Code,
        Self::Domain,
        Self::Service,
        Self::Contract,
        Self::Ui,
        Self::Test,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Code => "code",
            Self::Domain => "domain",
            Self::Service => "service",
            Self::Contract => "contract",
            Self::Ui => "ui",
            Self::Test => "test",
        }
    }

    pub fn parse_name(raw: &str) -> Result<Self, SveloError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "data" => Ok(Self::Data),
            "code" => Ok(Self::Code),
            "domain" => Ok(Self::Domain),
            "service" => Ok(Self::Service),
            "contract" => Ok(Self::Contract),
            "ui" => Ok(Self::Ui),
            "test" => Ok(Self::Test),
            _ => Err(SveloError::Analysis(format!(
                "unknown impact layer '{raw}'; expected one of data, code, domain, service, contract, ui, test"
            ))),
        }
    }
}

/// Typed artifact kinds represented as nodes in an [`ImpactReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactNodeKind {
    Table,
    Column,
    DbObject,
    Datastore,
    DataContract,
    SemanticDataset,
    File,
    Symbol,
    Entity,
    StateTransition,
    UseCase,
    Event,
    Service,
    Endpoint,
    ApiContract,
    GraphqlOperation,
    Screen,
    RolePolicy,
    Test,
}

impl ImpactNodeKind {
    pub const fn default_layer(self) -> ImpactLayer {
        match self {
            Self::Table | Self::Column | Self::DbObject | Self::Datastore => ImpactLayer::Data,
            Self::File | Self::Symbol => ImpactLayer::Code,
            Self::Entity | Self::StateTransition | Self::UseCase | Self::Event => {
                ImpactLayer::Domain
            }
            Self::Service | Self::Endpoint => ImpactLayer::Service,
            Self::DataContract
            | Self::SemanticDataset
            | Self::ApiContract
            | Self::GraphqlOperation => ImpactLayer::Contract,
            Self::Screen | Self::RolePolicy => ImpactLayer::Ui,
            Self::Test => ImpactLayer::Test,
        }
    }
}

/// Typed relationship between two nodes in the cross-layer impact graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactEdgeRelation {
    Reads,
    Writes,
    DefinesSchema,
    ForeignKey,
    MapsEntity,
    Imports,
    Calls,
    Implements,
    HandlesEndpoint,
    InvokesUseCase,
    TransitionsState,
    RaisesEvent,
    PublishesEvent,
    HandlesEvent,
    ExposesContract,
    ConsumesContract,
    CallsService,
    TriggersEndpoint,
    NavigatesTo,
    RequiresAccess,
    CoversSource,
}

/// How an impact edge was statically derived (15 fixed values, ADR 0028 E5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeProvenance {
    StaticImport,
    CompilerCall,
    SqlDdl,
    SqlLiteral,
    OrmMapping,
    ApiContract,
    GraphqlContract,
    EventChain,
    ServiceConfig,
    ServiceRoute,
    UiBinding,
    AccessPolicy,
    OdcsContract,
    SemanticModel,
    TestLink,
}

impl EdgeProvenance {
    pub const ALL: [Self; 15] = [
        Self::StaticImport,
        Self::CompilerCall,
        Self::SqlDdl,
        Self::SqlLiteral,
        Self::OrmMapping,
        Self::ApiContract,
        Self::GraphqlContract,
        Self::EventChain,
        Self::ServiceConfig,
        Self::ServiceRoute,
        Self::UiBinding,
        Self::AccessPolicy,
        Self::OdcsContract,
        Self::SemanticModel,
        Self::TestLink,
    ];
}

/// Explicit evidence blind spots and traversal truncations (13 fixed values, ADR 0028 E6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactGapKind {
    TruncatedDepth,
    TruncatedBudget,
    MissingCompiler,
    DynamicSql,
    NonLiteralTable,
    UnresolvedTarget,
    ExternalService,
    ExternalRepo,
    UnmappedTests,
    StaleEvidence,
    PartialExtractor,
    ColumnLevelConservative,
    AmbiguousSymbol,
}

impl ImpactGapKind {
    pub const ALL: [Self; 13] = [
        Self::TruncatedDepth,
        Self::TruncatedBudget,
        Self::MissingCompiler,
        Self::DynamicSql,
        Self::NonLiteralTable,
        Self::UnresolvedTarget,
        Self::ExternalService,
        Self::ExternalRepo,
        Self::UnmappedTests,
        Self::StaleEvidence,
        Self::PartialExtractor,
        Self::ColumnLevelConservative,
        Self::AmbiguousSymbol,
    ];

    pub const fn is_truncated_branch(self) -> bool {
        matches!(
            self,
            Self::TruncatedDepth
                | Self::TruncatedBudget
                | Self::ExternalService
                | Self::ExternalRepo
        )
    }
}

/// Direction in which a node was reached relative to the query seeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactDirection {
    Seed,
    Downstream,
    Upstream,
    Both,
}

/// Requested traversal direction (ADR 0028 E4).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ImpactQueryDirection {
    #[default]
    Downstream,
    Upstream,
    Both,
}

impl ImpactQueryDirection {
    pub fn parse_name(raw: &str) -> Result<Self, SveloError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "downstream" => Ok(Self::Downstream),
            "upstream" => Ok(Self::Upstream),
            "both" => Ok(Self::Both),
            _ => Err(SveloError::Analysis(format!(
                "unknown impact direction '{raw}'; expected downstream, upstream, or both"
            ))),
        }
    }
}

/// Bounded source evidence supporting an [`ImpactEdge`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ImpactEvidence {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// One affected or depended-on artifact in an [`ImpactReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactNode {
    pub id: String,
    pub kind: ImpactNodeKind,
    pub layer: ImpactLayer,
    pub label: String,
    pub depth: usize,
    pub direction: ImpactDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

/// One statically evidenced dependency edge between two [`ImpactNode`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactEdge {
    pub from: String,
    pub to: String,
    pub relation: ImpactEdgeRelation,
    pub provenance: EdgeProvenance,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ImpactEvidence>,
    pub evidence_total: usize,
}

/// One declared evidence gap or truncated branch (ADR 0028 E6).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ImpactGap {
    pub kind: ImpactGapKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<ImpactLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Completeness and analyzer-status disclosure for an [`ImpactReport`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactCoverage {
    pub complete: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub analyzers: BTreeMap<String, String>,
    pub truncated_branches: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

/// Echo of the normalized query inputs and resolved canonical seed IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactSelection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    pub direction: ImpactQueryDirection,
    pub max_depth: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<ImpactLayer>,
}

/// Aggregate counts derived from an [`ImpactReport`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactSummary {
    pub seeds: usize,
    pub nodes: usize,
    pub edges: usize,
    pub gaps: usize,
    pub max_depth_reached: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_layer: BTreeMap<ImpactLayer, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_provenance: BTreeMap<EdgeProvenance, usize>,
}

/// Standalone on-demand cross-layer impact report (ADR 0028 E2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub schema_version: u32,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    pub selection: ImpactSelection,
    pub summary: ImpactSummary,
    pub coverage: ImpactCoverage,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<ImpactNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<ImpactEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<ImpactGap>,
}

impl Default for ImpactReport {
    fn default() -> Self {
        Self {
            schema_version: IMPACT_SCHEMA_VERSION,
            revision: String::new(),
            projects: Vec::new(),
            selection: ImpactSelection::default(),
            summary: ImpactSummary::default(),
            coverage: ImpactCoverage::default(),
            nodes: Vec::new(),
            edges: Vec::new(),
            gaps: Vec::new(),
        }
    }
}

impl ImpactReport {
    /// Sorts nodes, edges, evidence and gaps deterministically and refreshes
    /// summary counts and `coverage.complete`.
    pub fn canonicalize(&mut self) {
        self.schema_version = IMPACT_SCHEMA_VERSION;
        self.selection.resolved.sort();
        self.selection.resolved.dedup();
        self.selection.layers.sort();
        self.selection.layers.dedup();
        self.nodes
            .sort_by(|a, b| (a.depth, a.layer, &a.id).cmp(&(b.depth, b.layer, &b.id)));
        for edge in &mut self.edges {
            edge.evidence.sort();
            edge.evidence.dedup();
            edge.evidence_total = edge.evidence_total.max(edge.evidence.len());
            edge.evidence.truncate(MAX_EVIDENCE_PER_EDGE);
        }
        self.edges.sort_by(|a, b| {
            (&a.from, &a.to, a.relation, a.provenance).cmp(&(
                &b.from,
                &b.to,
                b.relation,
                b.provenance,
            ))
        });
        self.gaps.sort();
        self.gaps.dedup();
        self.recompute_summary_and_coverage();
    }

    fn recompute_summary_and_coverage(&mut self) {
        let mut by_layer = BTreeMap::new();
        let mut by_provenance = BTreeMap::new();
        let mut seeds = 0usize;
        let mut max_depth_reached = 0usize;
        for node in &self.nodes {
            *by_layer.entry(node.layer).or_insert(0) += 1;
            if node.direction == ImpactDirection::Seed {
                seeds += 1;
            }
            max_depth_reached = max_depth_reached.max(node.depth);
        }
        for edge in &self.edges {
            *by_provenance.entry(edge.provenance).or_insert(0) += 1;
        }
        self.summary = ImpactSummary {
            seeds,
            nodes: self.nodes.len(),
            edges: self.edges.len(),
            gaps: self.gaps.len(),
            max_depth_reached,
            by_layer,
            by_provenance,
        };
        let truncated = self
            .gaps
            .iter()
            .filter(|g| g.kind.is_truncated_branch())
            .count();
        self.coverage.truncated_branches = self.coverage.truncated_branches.max(truncated);
        let analyzers_ok = self
            .coverage
            .analyzers
            .values()
            .all(|s| matches!(s.as_str(), "ready" | "skipped" | "not_applicable"));
        self.coverage.complete =
            self.gaps.is_empty() && self.coverage.truncated_branches == 0 && analyzers_ok;
    }
}

/// Parsed target selector conforming to ADR 0028 E3 (9 canonical prefixes + unprefixed).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactTarget {
    Table {
        schema: Option<String>,
        name: String,
    },
    Column {
        schema: Option<String>,
        table: String,
        column: String,
    },
    File(String),
    Symbol(String),
    Service(String),
    Endpoint {
        method: Option<String>,
        path: String,
    },
    Event(String),
    Screen(String),
    Contract(String),
    Unprefixed(String),
}

impl ImpactTarget {
    /// Parses and normalizes a raw target string according to ADR 0028 E3.
    pub fn parse(raw: &str) -> Result<Self, SveloError> {
        validate_raw_selector(raw)?;
        let trimmed = raw.trim();
        let Some((prefix, rest)) = trimmed.split_once(':') else {
            return Ok(Self::Unprefixed(trimmed.to_string()));
        };
        match prefix.to_ascii_lowercase().as_str() {
            "table" => parse_table_selector(rest),
            "column" => parse_column_selector(rest),
            "file" => parse_file_selector(rest),
            "symbol" => parse_non_empty("symbol", rest).map(Self::Symbol),
            "service" => parse_non_empty("service", rest).map(Self::Service),
            "endpoint" => parse_endpoint_selector(rest),
            "event" => parse_non_empty("event", rest).map(Self::Event),
            "screen" => parse_non_empty("screen", rest).map(Self::Screen),
            "contract" => parse_non_empty("contract", rest).map(Self::Contract),
            _ => Ok(Self::Unprefixed(trimmed.to_string())),
        }
    }

    /// Formats a canonical typed identifier string.
    pub fn canonical_id(&self) -> String {
        match self {
            Self::Table {
                schema: Some(s),
                name,
            } => format!("table:{s}.{name}"),
            Self::Table { schema: None, name } => format!("table:{name}"),
            Self::Column {
                schema: Some(s),
                table,
                column,
            } => format!("column:{s}.{table}.{column}"),
            Self::Column {
                schema: None,
                table,
                column,
            } => format!("column:{table}.{column}"),
            Self::File(path) => format!("file:{path}"),
            Self::Symbol(sym) => format!("symbol:{sym}"),
            Self::Service(svc) => format!("service:{svc}"),
            Self::Endpoint {
                method: Some(m),
                path,
            } => format!("endpoint:{m} {path}"),
            Self::Endpoint { method: None, path } => format!("endpoint:{path}"),
            Self::Event(ev) => format!("event:{ev}"),
            Self::Screen(scr) => format!("screen:{scr}"),
            Self::Contract(c) => format!("contract:{c}"),
            Self::Unprefixed(raw) => raw.clone(),
        }
    }
}

fn target_error(msg: impl Into<String>) -> SveloError {
    SveloError::Analysis(msg.into())
}

fn validate_raw_selector(raw: &str) -> Result<(), SveloError> {
    if raw.len() > MAX_TARGET_BYTES {
        return Err(target_error(format!(
            "target exceeds {MAX_TARGET_BYTES} UTF-8 bytes"
        )));
    }
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err(target_error(
            "target must not contain NUL or newline characters",
        ));
    }
    if raw.trim().is_empty() {
        return Err(target_error("target selector must not be empty"));
    }
    Ok(())
}

fn strip_sql_ident(segment: &str) -> String {
    let trimmed = segment.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
        .or_else(|| trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
        .unwrap_or(trimmed);
    unquoted.trim().to_ascii_lowercase()
}

fn parse_table_selector(rest: &str) -> Result<ImpactTarget, SveloError> {
    let parts: Vec<String> = rest.trim().split('.').map(strip_sql_ident).collect();
    if parts.iter().any(String::is_empty) {
        return Err(target_error(
            "table selector must be `[<schema>.]<table>` with non-empty identifiers",
        ));
    }
    match parts.as_slice() {
        [name] => Ok(ImpactTarget::Table {
            schema: None,
            name: name.clone(),
        }),
        [schema, name] => Ok(ImpactTarget::Table {
            schema: Some(schema.clone()),
            name: name.clone(),
        }),
        _ => Err(target_error(
            "table selector must have at most one schema qualifier (`[<schema>.]<table>`)",
        )),
    }
}

fn parse_column_selector(rest: &str) -> Result<ImpactTarget, SveloError> {
    let parts: Vec<String> = rest.trim().split('.').map(strip_sql_ident).collect();
    if parts.iter().any(String::is_empty) {
        return Err(target_error(
            "column selector must be `[<schema>.]<table>.<column>` with non-empty identifiers",
        ));
    }
    match parts.as_slice() {
        [table, column] => Ok(ImpactTarget::Column {
            schema: None,
            table: table.clone(),
            column: column.clone(),
        }),
        [schema, table, column] => Ok(ImpactTarget::Column {
            schema: Some(schema.clone()),
            table: table.clone(),
            column: column.clone(),
        }),
        _ => Err(target_error(
            "column selector requires `[<schema>.]<table>.<column>`",
        )),
    }
}

fn parse_file_selector(rest: &str) -> Result<ImpactTarget, SveloError> {
    let trimmed = rest.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.contains(':')
    {
        return Err(target_error(
            "file selector must be a root-relative path with forward slashes",
        ));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(target_error(
            "file selector must not be absolute or contain `.` or `..` segments",
        ));
    }
    let normalized = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        return Err(target_error("file selector must not be empty"));
    }
    Ok(ImpactTarget::File(normalized))
}

fn parse_endpoint_selector(rest: &str) -> Result<ImpactTarget, SveloError> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let (method, raw_path) = match tokens.as_slice() {
        [path] => (None, *path),
        [method, path] => {
            if !method.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err(target_error(
                    "endpoint HTTP method must contain ASCII letters only",
                ));
            }
            (Some(method.to_ascii_uppercase()), *path)
        }
        _ => {
            return Err(target_error(
                "endpoint selector must be `[<METHOD> ]<path>`",
            ));
        }
    };
    let without_query = raw_path.split('?').next().unwrap_or(raw_path);
    if !without_query.starts_with('/') {
        return Err(target_error("endpoint path must start with `/`"));
    }
    Ok(ImpactTarget::Endpoint {
        method,
        path: normalize_path_pattern(without_query),
    })
}

fn parse_non_empty(kind: &str, rest: &str) -> Result<String, SveloError> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(target_error(format!("{kind} selector must not be empty")));
    }
    Ok(trimmed.to_string())
}
