# ADR 0028: Cross-layer impact analysis (`archguard impact`)

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already extracts deterministic, static evidence across seven
architectural layers:

1. **Data layer:** relational datastores, schemas, tables, columns, primary and
   foreign keys, SQL objects (views, indexes, procedures, functions, triggers),
   ORM mappings and SQL string-literal read/write accesses
   ([ADR 0012](0012-datastore-tables.md)), Elasticsearch/OpenSearch artifacts
   ([ADR 0023](0023-elasticsearch-artifacts.md)), and ODCS data contracts /
   Apache Ossie semantic models ([ADR 0027](0027-data-contracts-and-semantic-models.md)).
2. **Code layer:** containment tree of modules and files, static import edges
   with source evidence (`Graph`), compiler-backed classes, methods, subtypes
   and resolved project calls (`CallAnalysis`, [ADR 0007](0007-compiler-sandbox.md)),
   and single-layer change neighborhoods (`change_context`).
3. **Domain layer:** entities, aggregates, relations, state machines and
   transitions, use cases, domain events, integration events, and message
   handlers ([ADR 0022](0022-domain-view.md)).
4. **Service & contract layer:** Compose/Kubernetes/Terraform services,
   configured HTTP/gRPC/Event dependencies, static HTTP route call chains
   (`ServiceRoute`, [ADR 0006](0006-arc42-diagram-catalogue.md)), imported
   OpenAPI specifications with declared consumer usages (`ApiContractReport`),
   and GraphQL schemas and consumer operations ([ADR 0014](0014-graphql-contracts.md)).
5. **Multi-repository layer:** project sets of 2–16 repositories
   ([ADR 0024](0024-project-sets.md)), `[views] backends`
   ([ADR 0021](0021-ui-flow-and-permission-simulator.md)), and multi-project
   workspace source graphs (`WorkspaceSourceReport`).
6. **UI & access layer:** screens, navigation transitions, UI actions calling
   HTTP endpoints, endpoint and service-layer access rules, and three-valued
   role reachability ([ADR 0021](0021-ui-flow-and-permission-simulator.md)).
7. **Verification layer:** imported JUnit test results with explicit source
   mappings and reverse-dependency test impact recommendations
   (`TestEvidenceReport`).

Each layer currently lives in its own model, command and view. When an
architect or coding agent asks *"What breaks if I rename column
`orders.status`, change `POST /checkout`, refactor `Order.cs`, or deprecate
`OrderPlaced`?"*, they must manually correlate outputs across `services`,
`contracts`, `domain`, `ui-flow`, `tests` and `change_context`.

## Decision

Introduce a deterministic, static **Cross-Layer Impact Analysis**
(`archguard impact`) that correlates ArchGuard's existing layer models into one
typed, evidence-backed blast-radius graph across CLI, MCP and Desktop UI.

### 1. Static only, on-demand projection, byte-identical when unused

- **No runtime execution, no database connections, no network fetches.** Impact
  is computed strictly from ArchGuard's existing static extractors, compiler
  helpers (when available) and explicitly imported snapshots (OpenAPI, JUnit
  mappings, `.archguard/ui-flow.json`, `.archguard/domain-model.json`).
- **On-demand projection.** `ImpactReport` is a standalone model computed on
  request; it adds no serialized fields to `Graph`, `Report`,
  `ServiceTopology`, `UiFlow` or `DomainModel`.
- **Byte-identical when unused.** Existing CLI commands, golden files, MCP
  tools (including `change_context` with default arguments) and desktop views
  remain byte-identical and pay zero additional analysis cost when impact
  analysis is not invoked.

### 2. Target addressing and strict disambiguation

Targets follow an explicit `<kind>:<selector>` syntax (up to 16 explicit
targets per query, each 1..=1024 UTF-8 bytes without NUL, plus optional
`--base <git-ref>` to seed from Git-changed files reusing `change_context`'s
safe read-only Git diff):

| Prefix | Selector syntax | Matches |
| --- | --- | --- |
| `table:` | `[<schema>.]<name>` | Normalized relational table (`ServiceTable`, `TableAccess`, `SharedDatastore`) |
| `column:` | `[<schema>.]<table>.<column>` | `TableColumn`, `TableForeignKey`, ODCS schema property (ADR 0027) |
| `file:` | `<root-relative-path>` | Concrete file node in `Graph` (no `..`, no backslash, no symlink escape) |
| `symbol:` | `<compiler-id \| Class \| Class.method>` | `CallClass`, `CallMethod`, or `DomainModel` entity/use-case |
| `service:` | `<service-id \| unique-name>` | `ServiceTopology.services` |
| `endpoint:` | `[<METHOD> ]<path>` | `ServiceRoute`, `UiFlow.endpoints`, OpenAPI `ApiOperation` (normalized path matching) |
| `event:` | `<type-or-topic>` | `DomainEvent`, `IntegrationEvent`, `MessageHandler`, event dependencies |
| `screen:` | `<screen-id \| route>` | `UiFlow.screens` |
| `contract:` | `<id \| provider \| coordinate>` | OpenAPI `ApiContract`/`ApiOperation`, GraphQL `GraphqlContract`/coordinate, ODCS contract (ADR 0027) |

**Unprefixed shorthand and disambiguation:**

- A bare target without a recognized prefix resolves as `file:<raw>` if it
  matches a concrete source file; otherwise all target resolvers are probed in
  deterministic order.
- **Unique match (1 candidate):** accepted and echoed with its canonical typed
  ID in `selection.resolved`.
- **Ambiguous match (>1 candidates, e.g. `orders` matching both `table:orders`
  and `service:orders`):** rejected with an error listing every canonical
  candidate; ArchGuard never guesses.
- **No match (0 candidates):** for explicit targets, fails with an explicit
  unresolved-target error; for `--base <git-ref>` diff seeds (deleted,
  non-source or ambiguous files), emits `unresolved_target` records and
  continues with the uniquely resolved seeds (mirroring `change_context.rs`).

### 3. Unified cross-layer data model (`archguard-core`)

`ImpactReport` (`schema_version: 1`) models seven ordered layers
(`ImpactLayer`: `data`, `code`, `domain`, `service`, `contract`, `ui`, `test`):

- **`ImpactNode`:** canonical `id` (`<kind>:<key>`, or `<project>::<kind>:<key>`
  in project sets), `kind` (`table`, `column`, `db_object`, `datastore`,
  `data_contract`, `semantic_dataset`, `file`, `symbol`, `entity`,
  `state_transition`, `use_case`, `event`, `service`, `endpoint`,
  `api_contract`, `graphql_operation`, `screen`, `role_policy`, `test`),
  `layer`, `label`, `depth` (`0` = seed), `direction` (`seed`, `downstream`,
  `upstream`, `both`), optional `project` (omitted outside project sets),
  optional `file`/`line` for click-to-source, and compact `metadata`.
- **`ImpactEdge`:** `from`, `to`, `relation` (`reads`, `writes`,
  `defines_schema`, `foreign_key`, `maps_entity`, `imports`, `calls`,
  `implements`, `handles_endpoint`, `invokes_use_case`, `transitions_state`,
  `raises_event`, `publishes_event`, `handles_event`, `exposes_contract`,
  `consumes_contract`, `calls_service`, `triggers_endpoint`, `navigates_to`,
  `requires_access`, `covers_source`), mandatory **`provenance`**
  (`EdgeProvenance`), bounded evidence sample (up to 3 sorted `ImpactEvidence`
  entries with `file`, `line`, `detail`, optional `project`) and
  `evidence_total`.
- **`EdgeProvenance`:** every edge declares how it was obtained:
  `static_import`, `compiler_call`, `sql_ddl`, `sql_literal`, `orm_mapping`,
  `api_contract`, `graphql_contract`, `event_chain`, `service_config`,
  `service_route`, `ui_binding`, `access_policy`, `odcs_contract`,
  `semantic_model`, or `test_link`.

### 4. Direction semantics and cross-layer correlation

Default query direction is **`downstream`** (blast radius: *"what is affected
if target changes?"*), following reverse dependency edges from provider/schema/
callee toward consumers/callers/UI/tests. **`upstream`** (*"what does target
depend on?"*) traverses forward dependency edges; **`both`** traverses both
directions independently without mixing path directions (as in
`change_context_graph.rs`).

Correlation stitches existing layer outputs without re-implementing parsers:

1. **Data ↔ Data:** `column` ↔ owning `table`, `TableForeignKey` references,
   `DbObject` (views, triggers, indexes, procedures, functions) referencing a
   table, and ADR 0027 ODCS contracts / Ossie datasets via an optional hook.
2. **Data ↔ Code / Domain / Service:** `ServiceTable.evidence` (`sql_ddl`,
   `orm_mapping`) and `TableAccess.evidence` (`sql_literal`, recording
   `read`/`write`) link tables to owning services and source files; domain
   `Entity` declarations in the same file link tables to the domain layer.
3. **Code ↔ Code:** `CallAnalysis.calls` (`resolution == "project"`,
   `compiler_call`, including interface/subtype dispatch) and `Graph.edges`
   (`static_import`). Namespace-only (`/*`) and ambiguous file nodes are never
   guessed into concrete edges.
4. **Code / Domain ↔ Service / Contract / Event:** `domain_chain::chains`
   bridges `Entity` ↔ `StateTransition` ↔ `UseCase` ↔ `EndpointAccess` /
   `MessageHandler` ↔ `DomainEvent` / `IntegrationEvent` (`event_chain`).
   `UiFlow.handler_sites` and `ServiceRoute` link files/handlers to endpoints;
   `ServiceTopology.dependencies`, `ServiceRoute.steps`, `ApiContract.usages`
   and `GraphqlReport.links` bridge provider services/contracts to consumers.
5. **Endpoint ↔ UI & Roles:** `join_actions_to_endpoints` links HTTP endpoints
   to `Action`s and `Screen`s (`ui_binding`); `UiFlow.transitions` links
   reaching navigation paths; `EndpointAccess.access`, `UiFlow.service_layers`
   and `domain_chain::rights` surface affected `role_policy` entries in
   three-valued logic (`allowed` / `denied` / `unknown`).
6. **Code ↔ Tests:** every reached source file is queried through
   `test_evidence::test_impact` (and `workspace_test_impact` in multi-project
   workspaces) to attach `test` nodes (`test_link`) with `reason`, `outcome`
   and `duration_seconds`.

**Multi-repository Project Sets ([ADR 0024](0024-project-sets.md)):**

When invoked with a project set (`--set <file>` or multiple roots / MCP
`paths`), each member repository is analyzed strictly inside its own root
(preserving ADR 0024's trust boundary). Local impact graphs are then linked
across project boundaries via canonical shared keys:

- Normalized relational tables `(database?, schema?, table)` and ODCS contract
  IDs (ADR 0027).
- Integration event type names (`IntegrationEvent.type_name` publisher in repo
  A → `MessageHandler.message` in repo B).
- HTTP / GraphQL / OpenAPI endpoints and service names matching provider routes
  or contracts across member repositories.

### 5. Honest evidence ("Missing evidence is not a zero")

Absence of an edge never proves absence of runtime impact. `ImpactReport`
carries an explicit `gaps: Vec<ImpactGap>` list and `coverage: ImpactCoverage`
(`complete: bool`, per-analyzer status map, `truncated_branches`, fixed
`limitations`):

- **`missing_compiler`:** `CallAnalysis` is `unavailable` or `partial` for a
  language encountered during traversal; file-level imports are used instead of
  method-level calls.
- **`dynamic_sql` / `non_literal_table`:** propagated from `ServiceTopology`
  diagnostics on any reached service/file (runtime-built SQL, interpolated table
  names, or file/literal limits).
- **`column_level_conservative`:** when starting from `column:<table>.<col>`,
  SQL/ORM accesses tracked only at table granularity (ADR 0012) are traversed
  conservatively and explicitly marked as table-level over-approximation.
- **`external_service` / `external_repo` (`truncated_branch`):** a dependency,
  consumer or `[views] backends` target lies outside the analyzed root/set.
- **`truncated_depth` / `truncated_budget` (`truncated_branch`):** traversal
  stopped at `max_depth` or the node/edge budget while unexplored edges
  remained.
- **`unmapped_tests` / `stale_evidence`:** JUnit test evidence is missing,
  partially mapped or stale; `0` linked tests is never presented as safe to
  skip tests.
- **`partial_extractor` / `unresolved_target` / `ambiguous_symbol`:** carried
  from `UiFlow.complete == false`, `DomainModel.complete == false`,
  `ServiceTopology.complete == false`, or unresolved diff seeds.

Whenever any gap is present or any consulted analyzer is incomplete,
`coverage.complete` is `false`.

### 6. Graph traversal, cycle safety and complexity bounds

- **Single-pass index (`O(V + E)`):** all layer models are indexed once into
  interned node IDs and sorted adjacency lists before traversal; no per-match
  or per-hop linear scans across source files or tables.
- **Cycle protection:** BFS (`VecDeque`) maintains a `visited` set per
  direction, terminating deterministically on file cycles, service cycles,
  UI navigation loops and integration-event feedback loops.
- **Explicit bounds:** `max_depth` defaults to `4` (hard cap `8`); node budget
  defaults to `500` (hard cap `2 000`); edge budget defaults to `2 000` (hard
  cap `10 000`). Deterministic ordering by `(depth, layer, id)` guarantees
  reproducible output and revision hashes regardless of input iteration order.

### 7. Presentation across ArchGuard surfaces

#### 7.1 CLI (`archguard-cli`)

New subcommand `archguard impact [TARGET...]`:

- Flags: `--base <git-ref>`, `--direction downstream|upstream|both` (default
  `downstream`), `--depth <0..=8>` (default `4`), `--layers <csv>`,
  `--max-nodes <N>`, `--set <file>` / `--paths <dir>...`, `--format
  text|json|mermaid`.
- `text`: grouped by layer with hop depth, provenance tag, `file:line`
  evidence, summary counts, and an explicit **Gaps & truncated branches**
  section.
- `json`: canonical `ImpactReport` JSON.
- `mermaid`: layered `flowchart LR` with one `subgraph` per `ImpactLayer`,
  styled seed nodes, provenance-labeled edges, and dashed gap/truncated-branch
  nodes (`archguard-report`).
- Exit codes: `0` success, `2` usage / ambiguous target error, `3` analysis /
  unresolved explicit target / IO error.

#### 7.2 MCP (`archguard-mcp`)

- **New tool `impact_analysis`:** accepts `path` (or `paths` for project sets,
  every path confined to the MCP server root), `targets`, `base`, `direction`,
  `depth`, `layers`, `max_bytes` (`1024..=16384`, default `4096`), `offset`,
  `limit` (`1..=100`, default `20`), and `expected_revision`.
- **Revision-bound pagination & 4-KiB guard:** follows `change_context_tools.rs`
  exactly — emits complete records only (summary/coverage header always
  preserved, then seeds, gaps, direct hits, transitive hits), marks oversized
  single items in `omissions[]` rather than silently truncating identifiers,
  and rejects stale continuations when `expected_revision` differs.
- **Link from `change_context`:** add optional `include_impact: Option<bool>`
  (default `false`) to `ChangeContextParams`. When `false` (default),
  `change_context` stays byte-identical and avoids running service/UI/domain
  analyzers. When `true`, `change_context` appends compact
  `kind: "cross_layer_impact_summary"` records (affected layer counts,
  top services/tables/screens/tests and gap count) with the exact canonical
  selectors to drill down via `impact_analysis`.

#### 7.3 Desktop UI (`archguard-desktop` & `archguard-desktop-ui`)

- **No 14th top-level tab.** [app.slint](../../crates/svelo-desktop-ui/ui/app.slint)
  and `panes::VIEWS` stay at 13 view-bar tabs.
- **On-demand inspector view (`IMPACT = "impact"`):** follows the established
  non-view-bar view-tab pattern of `COMPARE` (`compare_view.slint`) and `FILE`
  (`file_view.slint`) in `panes.rs`:
  - Triggered from context menus / inline `"Impact"` actions in **Database**
    (tables/columns), **Graph & File** (files/modules), **Services**
    (services/routes), **Domain** (entities/events) and **Screens**
    (screens/endpoints), opening `ImpactView` side-by-side in the right pane
    (or as a view tab), plus `View → Impact analysis…` for free target entry.
  - Runs on a background worker thread with cancellation token (matching
    `compare_ui.rs`).
  - Displays target bar, direction toggle (`Downstream` / `Upstream` / `Both`),
    depth selector, explicit amber **Gaps & truncated branches** banner,
    collapsible 7-layer tree/list with provenance badges and click-to-open
    `file:line` or reveal in Graph/Database/Domain, and integrates into
    `File → Export` (Markdown + Mermaid, JSON).

### 8. Crate placement

Strictly conforms to `scripts/checks/check_architecture.py` without adding any
new workspace crate or dependency edge:

- **`archguard-core` (L0):** `src/impact.rs` — pure data model (`ImpactReport`,
  `ImpactNode`, `ImpactEdge`, `ImpactGap`, `ImpactTarget`, `EdgeProvenance`,
  `ImpactLayer`) and target parser.
- **`archguard-report` (L1):** `src/impact.rs` — deterministic Text, JSON and
  Mermaid renderers for `ImpactReport`.
- **`archguard-engine` (L2):** `src/impact/` (`mod.rs`, `target.rs`,
  `correlate.rs`, `traverse.rs`, `project_set.rs`) — the only L2 crate with
  access to all seven layers (`Graph`, `CallAnalysis`, `ServiceTopology`,
  `ApiContractReport`, `DomainModel`, `UiFlow`, `TestEvidenceReport`,
  `ProjectSet`).
- **`archguard-cli` / `archguard-mcp` / `archguard-desktop` /
  `archguard-desktop-ui` (L3 & L0 UI):** thin command, MCP pagination tool and
  Slint view/controller adapters.

## Alternatives

- **New top-level `Impact` tab in the Desktop UI.** Rejected: the view bar
  already holds 13 tabs, and an impact query always needs a seed target. An
  on-demand side-pane/view-tab (`IMPACT = "impact"`, like `COMPARE` and `FILE`)
  triggered from any table, file, service, entity or screen keeps the header
  compact and matches how architects inspect blast radius in context.
- **Place impact correlation in `archguard-services` or a new L2 crate.**
  Rejected: `archguard-services` cannot depend on `archguard-semantic`,
  `archguard-flow-*`, `ui_flow`, `domain_model` or `test_evidence` without
  breaking the layered DAG in `check_architecture.py`. `archguard-engine` is
  already the sole L2 orchestrator across all layer models.
- **Always run full cross-layer impact inside `change_context`.** Rejected:
  `change_context` is called frequently by coding agents on every edit and must
  stay fast and byte-identical for existing callers. Making cross-layer summary
  opt-in (`include_impact: true`) plus a dedicated `impact_analysis` MCP tool
  preserves both speed and golden stability.
- **Heuristic name matching for ambiguous bare targets.** Rejected: silently
  picking `table:orders` over `service:orders` hides real impact on the other
  artifact. Refusing ambiguity and returning canonical candidates upholds
  ArchGuard's determinism and honest-evidence principles.
- **Persist a separate `.archguard/impact.db` index.** Rejected: ArchGuard's
  in-memory analyses already build all underlying models fast and deterministically
  from cached graphs and static walks; an extra persistent index would create
  cache-invalidation hazards without solving a measured bottleneck.

## Consequences

- Architects and AI coding agents gain a single, deterministic query for
  end-to-end blast radius from database columns through code, domain events,
  services, contracts and UI screens to affected tests — including across
  multi-repository Project Sets.
- Every edge carries explicit provenance and `file:line` evidence, and every
  blind spot (missing compiler, dynamic SQL, table-level column approximation,
  external service, unmapped tests, depth/budget cap) is surfaced as an
  `ImpactGap` instead of a misleading zero.
- Existing commands, golden files, MCP tools and the 13-tab desktop view bar
  remain unchanged when impact analysis is not used.
- Running full cross-layer impact invokes multiple layer analyzers (`Graph`,
  `CallAnalysis`, `ServiceTopology`, `UiFlow`, `DomainModel`,
  `ApiContractReport`, `TestEvidenceReport`); layer filtering (`--layers`) and
  lazy analyzer invocation (skipping `UiFlow`/`DomainModel` when excluded by
  `--layers` or when `--depth 0`) keep latency bounded.

## Open points

- **Column-level SQL projection:** ADR 0012 currently extracts table-level
  read/write accesses from SQL literals, not individual referenced columns in
  `SELECT`/`WHERE`/`SET`. Until a follow-up extracts column references from
  `sqlparser` ASTs, `column:<table>.<col>` conservatively falls back to
  table-level accesses with an explicit `column_level_conservative` gap.
- **ODCS & Apache Ossie live hook ([ADR 0027](0027-data-contracts-and-semantic-models.md)):**
  `EdgeProvenance::OdcsContract` and `EdgeProvenance::SemanticModel` are
  reserved in `archguard-core` now; once ADR 0027's `DataContractReport` and
  `SemanticModelReport` land on `ServiceTopology`, a small correlator step in
  `archguard-engine/src/impact/` will connect them without schema changes.
- **CI blast-radius gate:** whether a future `[rules]` policy (e.g., blocking
  PRs whose blast radius touches `deprecated` contracts or crosses declared
  domain boundaries) should promote impact metrics into `archguard check`.

## History

- **2026-12-08:** Proposed as ADR 0028 after auditing `change_context`,
  `domain_chain`, `ui_flow`, `project_set`, `test_evidence`,
  `service_tables` / `service_table_access`, `archguard-mcp` and
  `archguard-desktop-ui`.
