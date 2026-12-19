//! The value types of the graph-DB mirror, shared by the `db` backend and
//! its callers whether or not the `db` feature is built.

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// Result of a read-only openCypher query against the graph-DB mirror
/// (Kap. 8): the returned column names, the rows as JSON values and whether
/// more rows existed than the requested `limit` allowed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryResult {
    /// Column names in return order, as reported by the database.
    pub columns: Vec<String>,
    /// One entry per returned row, one JSON value per column.
    pub rows: Vec<Vec<JsonValue>>,
    /// `true` if the database had more rows than `limit` permitted.
    pub truncated: bool,
}

/// One row of the T41 `snapshot` node table: the trend numbers the
/// engine derives from a [`Report`] (see `svelo_engine::snapshot_record`).
/// The store deliberately knows no engine types — this is the plain,
/// store-side transfer shape; `cycle_hashes` carries the stable per-cycle
/// hashes joined by `\n`. `id` is the primary key (`<ts>-<sha_or_notag>`):
/// recording the same id again replaces the row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SnapshotRecord {
    /// Primary key of the row, e.g. `1730000000-abc1234`.
    pub id: String,
    /// Unix seconds at snapshot time.
    pub taken_at: i64,
    /// Short git SHA, or `notag`.
    pub git_sha: String,
    /// Optional `--tag` label.
    pub tag: Option<String>,
    /// Number of cyclic SCCs.
    pub cycles: i64,
    /// Size of the largest SCC.
    pub largest_scc: i64,
    /// Lakos ACD.
    pub acd: f64,
    /// Edge count.
    pub edges: i64,
    /// Stable cycle hashes joined by `\n` (empty string for none).
    pub cycle_hashes: String,
}

/// Multi-layer graph payload mirrored into LadybugDB by `LadybugStore::sync_rich`.
///
/// Defined unconditionally (slim and `db` builds alike) so callers can build
/// and serialize the transfer shape without coupling to the native backend.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RichGraphPayload {
    /// Source file nodes with optional size and Git activity metrics.
    pub files: Vec<RichFileNode>,
    /// Declared type nodes (classes, interfaces, structs, traits, enums).
    pub types: Vec<RichTypeNode>,
    /// Declared method/function nodes with optional complexity and loop metrics.
    pub methods: Vec<RichMethodNode>,
    /// Logical or deployable service nodes.
    pub services: Vec<RichServiceNode>,
    /// Relational database table nodes owned or accessed by services.
    pub db_tables: Vec<RichDbTableNode>,
    /// File-to-type declaration edges (`file.path -> type.id`).
    pub declares_type: Vec<(String, String)>,
    /// Type-to-method declaration edges (`type.id -> method.id`).
    pub declares_method: Vec<(String, String)>,
    /// Inheritance edges (`sub_type.id -> base_type.id`).
    pub extends: Vec<(String, String)>,
    /// Interface/trait implementation edges (`type.id -> iface_type.id`).
    pub implements: Vec<(String, String)>,
    /// Static method call edges with dispatch and lexical loop-depth metadata.
    pub calls: Vec<RichCallEdge>,
    /// Inter-service and self-service call edges.
    pub calls_service: Vec<RichServiceCallEdge>,
    /// Service-to-table access edges with access mode.
    pub accesses_table: Vec<RichTableAccessEdge>,
}

/// One row of the `file` node table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichFileNode {
    /// Repository-relative canonical file path (primary key).
    pub path: String,
    /// Source language identifier.
    pub lang: String,
    /// Lines of code, when measured.
    pub loc: Option<i64>,
    /// Git commit count touching the file, when measured.
    pub churn: Option<i64>,
    /// Distinct contributor count, when measured.
    pub contributors: Option<i64>,
    /// Number of authors covering 50% of file changes, when measured.
    pub bus_factor_50: Option<i64>,
    /// Days between first and last observed Git commit, when measured.
    pub active_days: Option<i64>,
}

/// One row of the `type` node table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichTypeNode {
    /// Stable semantic type identifier (primary key).
    pub id: String,
    /// Short type name.
    pub name: String,
    /// Type kind (e.g. `class`, `interface`, `struct`, `trait`, `enum`).
    pub kind: String,
    /// Enclosing package, namespace, or module name.
    pub package: String,
    /// Declaring source file path.
    pub file: String,
    /// Whether the type is abstract, when known.
    pub is_abstract: Option<bool>,
    /// Declared visibility (e.g. `public`, `internal`, `private`), when known.
    pub visibility: Option<String>,
    /// Coupling Between Objects, when measured.
    pub cbo: Option<i64>,
    /// Response For a Class, when measured.
    pub rfc: Option<i64>,
    /// Depth of Inheritance Tree, when measured.
    pub dit: Option<i64>,
    /// Number of Children, when measured.
    pub noc: Option<i64>,
    /// Weighted Methods per Class, when measured.
    pub wmc: Option<i64>,
    /// Lack of Cohesion in Methods (LCOM4), when measured.
    pub lcom4: Option<i64>,
}

/// One row of the `method` node table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichMethodNode {
    /// Stable semantic method identifier (primary key).
    pub id: String,
    /// Owning type identifier.
    pub class_id: String,
    /// Short method name.
    pub name: String,
    /// Method signature.
    pub signature: String,
    /// Declaring source file path.
    pub file: String,
    /// 1-based declaring line number.
    pub line: i64,
    /// Cyclomatic complexity, when measured.
    pub cyclomatic: Option<i64>,
    /// Cognitive complexity, when measured.
    pub cognitive: Option<i64>,
    /// Maximum lexical loop nesting depth inside this method, when measured.
    pub loop_depth: Option<i64>,
    /// Transitive interprocedural loop nesting depth, when measured.
    pub transitive_loop_depth: Option<i64>,
}

/// One row of the `service` node table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichServiceNode {
    /// Logical service name (primary key).
    pub name: String,
    /// Service kind (e.g. `http`, `grpc`, `worker`).
    pub kind: String,
    /// Detected runtime or language stack, when known.
    pub runtime: Option<String>,
}

/// One row of the `db_table` node table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichDbTableNode {
    /// Canonical database table identifier (primary key).
    pub id: String,
    /// Owning or associated service name.
    pub service: String,
    /// Optional relational schema name.
    pub schema: Option<String>,
    /// Table name.
    pub name: String,
}

/// One edge of the `calls` relationship table (`method -> method`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichCallEdge {
    /// Caller method identifier.
    pub from_method: String,
    /// Callee method identifier.
    pub to_method: String,
    /// Call dispatch kind (e.g. `direct`, `virtual`, `interface`).
    pub dispatch: String,
    /// Source file containing the call site.
    pub file: String,
    /// 1-based line number of the call site.
    pub line: i64,
    /// Lexical loop nesting depth at the call site.
    pub in_loop_depth: i64,
}

/// One edge of the `calls_service` relationship table (`service -> service`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichServiceCallEdge {
    /// Calling service name.
    pub from_service: String,
    /// Target service name (equal to `from_service` for self-calls).
    pub to_service: String,
    /// Transport/dependency kind (e.g. `http`, `grpc`).
    pub kind: String,
    /// `true` when the service calls itself.
    pub self_call: bool,
}

/// One edge of the `accesses_table` relationship table (`service -> db_table`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RichTableAccessEdge {
    /// Accessing service name.
    pub service: String,
    /// Target `db_table` identifier.
    pub table_id: String,
    /// Access mode (e.g. `read`, `write`, `read_write`).
    pub mode: String,
}
