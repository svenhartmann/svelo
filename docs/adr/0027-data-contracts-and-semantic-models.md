# ADR 0027: Data contracts (ODCS) and semantic models (Apache Ossie)

- **Status:** accepted
- **Date:** 2026-12-07

## Context

ArchGuard already extracts static datastore topology, relational tables with
columns, primary keys and foreign keys, and per-service read/write table
accesses ([ADR 0012](0012-datastore-tables.md)), as well as API contracts for
OpenAPI, AsyncAPI and GraphQL ([ADR 0014](0014-graphql-contracts.md)) and
Elasticsearch artifacts ([ADR 0023](0023-elasticsearch-artifacts.md)).

Two gaps remain on the data side:

1. **No declared data boundaries.** When two services touch the same table,
   `service_tables` reports a shared table without knowing whether that table
   is a private internal store of one service or an explicitly published data
   interface with an owner, schema promise, deprecation policy and consumers.
   The **Open Data Contract Standard (ODCS)** (Bitol / Linux Foundation AI &
   Data, v3.x, latest v3.2.0) has emerged as the declarative YAML-in-Git
   standard for these operational data contracts.
2. **No link from physical tables to analytical business semantics.** In data
   mesh setups, monorepos and cross-repository project sets
   ([ADR 0024](0024-project-sets.md)), BI/analytics layers define reusable
   datasets, join relationships, metrics and LLM guardrails (`ai_context`) on
   top of physical tables. **Apache Ossie (incubating)** — formerly Open
   Semantic Interchange (OSI), accepted into the Apache Incubator in July 2026
   — standardizes this semantic layer as YAML/JSON files in Git.

Both standards are declarative, version-controlled next to code, and readable
without runtime cluster access or new external parser dependencies
(`serde_yaml_ng`, `serde_json` and `sqlparser` are already in the workspace).
However, their maturity differs: ODCS v3.x is stable and unambiguous on top
level (`kind: DataContract`), whereas Apache Ossie is still pre-1.0
(`v0.1.x` / `v0.2-dev`) and primarily used in analytics/BI repositories.

## Decision

Introduce static support for **ODCS (Phase 1)** and **Apache Ossie (Phase 2)**
as one coherent data-layer extension across the topology, contracts, desktop
UI, arc42 documentation, CLI and MCP server.

### 1. Static only, found in source, byte-identical when absent

- No database/warehouse connection, no runtime quality execution (tools such as
  `datacontract` CLI or Soda remain responsible for runtime checks), and no
  network schema fetches.
- Both ODCS and Ossie documents are **discovered directly from the repository**
  (like GraphQL in [ADR 0014](0014-graphql-contracts.md), not imported), using
  the existing no-follow bounded file reader (`archguard-flow-common`),
  respecting discovery exclusions and skipping test/fixture paths unless
  configured.
- New fields on `ServiceTopology` / contract reports are omitted from
  serialization when empty so repositories without ODCS or Ossie files produce
  byte-identical CLI, MCP and golden-file outputs.
- Every unread, ambiguous or unsupported construct yields an explicit
  diagnostic with `file:line` and clears `complete`; nothing is silently
  skipped.

### 2. Strict file detection and lookalike guards

Repositories contain many unrelated YAML/JSON files (Kubernetes, Compose,
OpenAPI, Helm, GitHub Actions, dbt). Detection requires strict top-level
signatures, each backed by negative lookalike tests:

- **ODCS (Phase 1):** YAML (`.yaml`/`.yml`) or JSON file whose top-level object
  carries `kind: "DataContract"` and `apiVersion` matching `v3.*` (unsupported
  major versions such as `v2.*` emit a diagnostic instead of silent skip).
  Lookalikes with `kind:` from Kubernetes (`Deployment`, `Service`, …) or
  OpenAPI (`openapi:`) are rejected.
- **Apache Ossie (Phase 2):** YAML/JSON file that either declares an Ossie
  `$schema` reference (e.g. `ossie-schema.json`) or carries top-level `version`,
  `name` and `datasets` (where `datasets` is a sequence of objects with `name`
  and `source`) and is **not** OpenAPI, AsyncAPI, ODCS, Compose, Kubernetes or
  a dbt `schema.yml`. Supported Ossie spec versions are pinned explicitly;
  unknown spec versions emit a diagnostic.

### 3. Phase 1 — ODCS (Open Data Contract Standard v3.x)

#### 3.1 Extracted model (`archguard-core`)

`DataContractReport` (attached to `ServiceTopology.data_contracts` and exposed
through the contract report):

- **Contract header:** `id`, `name`, `version`, `status` (`active`, `draft`,
  `deprecated`, `retired`, …), `domain`, `api_version`, owning `service` (by
  deepest service build context/project directory, else unknown), `file`,
  `line`.
- **Servers (`servers[]`):** `server`, `type` (`postgresql`, `snowflake`,
  `kafka`, `bigquery`, `iceberg`, `s3`, …), `environment`, `database`,
  `schema`.
- **Schema objects (`schema[]`):** `name`, `physical_name`, `physical_type`,
  `description`, `properties[]` (`name`, `logical_type`, `physical_type`,
  `primary_key`, `nullable`, `deprecated`, `classification`, semantic role,
  line evidence).
- **Governance metadata (read-only text):** `team` (name, members/roles),
  `roles[]`, `quality[]` (type, description, query/rule text — never executed),
  `sla_properties[]`, `ai_context` (ODCS v3.2+).
- **Project-set merge ([ADR 0024](0024-project-sets.md)):** Contracts from all
  member projects merge with project-qualified paths so contracts in a producer
  repo match table accesses in a consumer repo.

#### 3.2 Correlation with `datastores` ([ADR 0012](0012-datastore-tables.md))

After `service_tables` and `service_table_access` run:

- Match each ODCS schema object against `datastores.tables` by normalized
  `(schema, physical_name/name)` (same schema-matching rule as ADR 0012:
  schema counts only when both sides name one).
- Match `servers[]` against `datastores.nodes` by normalized engine type and
  database name where available.
- Attribute `datastores.accesses` (`read` / `write`) per matched table to the
  contract as observed static **writers** and **consumers**.
- Enrich shared-table entries in `datastores.shared` with the matching contract
  reference (`contract_id`, `status`) so architects can immediately distinguish
  a contracted data interface from an accidental shared-table coupling.

#### 3.3 Findings (topology/contract level, no `check` gate break yet)

Computed deterministically from ODCS + `datastores` (following the pattern of
[ADR 0023](0023-elasticsearch-artifacts.md) — reported in `ServiceTopology`,
`archguard contracts` and MCP, **not** failing `archguard check` by default):

- `contract_table_missing`: an `active` ODCS schema object matches no known
  table when the repository/owning service has table evidence.
- `contract_column_drift`: a declared ODCS property is missing from the matched
  DDL/ORM table's columns, or contradicts `primary_key` / `nullable` when both
  sides declare it.
- `contract_undeclared_writer`: a service outside the contract's owning service
  (and not listed in producer roles) has static `write` access to the contracted
  table.
- `contract_deprecated_usage`: a service statically reads or writes a table or
  contract marked `deprecated` / `retired`.
- **Breaking changes (explicit baseline, like GraphQL in ADR 0014):**
  `archguard contracts --odcs-baseline` writes `.archguard/odcs-contracts.json`
  and reports `breaking` (removed object/property, newly non-nullable/PK,
  narrowed type), `review` (type/SLA change) and `info` (added optional
  property) together with statically observed consumer services.

### 4. Phase 2 — Apache Ossie (Semantic Models)

#### 4.1 Extracted model (`archguard-core`)

`SemanticModelReport` (attached to `ServiceTopology.semantic_models`):

- **Model header:** `name`, `version`, `description`, `ai_context`, owning
  `service` (if inside a service directory), `file`, `line`.
- **Datasets (`datasets[]`):** `name`, `source` (raw and parsed
  `catalog.schema.table`), `primary_key[]`, `fields[]` (`name`, `datatype`,
  `is_time_dimension`, `expression_sql`, `ai_context`, line evidence).
- **Relationships (`relationships[]`):** `name`, `left_dataset`,
  `right_dataset`, `keys[]` (`left_field`, `right_field`), `cardinality`.
- **Metrics (`metrics[]`):** `name`, `scope` (model or dataset), `datatype`,
  `expression_sql`, `description`, `ai_context`, line evidence.

#### 4.2 Correlation and findings

- Resolve each `dataset.source` against (1) ODCS schema objects and (2)
  `datastores.tables` from ADR 0012.
- Where `expression.sql` is a literal SQL fragment, extract referenced
  dataset/field identifiers conservatively; unsupported expressions record a
  diagnostic rather than guessing.
- Findings (topology level, same policy as Phase 1):
  - `semantic_unresolved_source`: `dataset.source` matches neither a known
    table nor an ODCS contract (only when table or ODCS evidence exists in the
    analyzed scope/project set).
  - `semantic_broken_relationship`: a relationship references an unknown
    dataset or field name.
  - `semantic_deprecated_source`: a dataset targets a `deprecated`/`retired`
    ODCS contract.

### 5. Presentation across ArchGuard surfaces

#### 5.1 Desktop UI (`archguard-desktop` & `archguard-desktop-ui`)

To avoid adding a 14th top-level tab to [app.slint](../../crates/svelo-desktop-ui/ui/app.slint):

1. **Rename the `Database` top-level tab to `Data`** (internal view id remains
   `"database"` or aliases cleanly so saved pane layouts keep working; user
   label becomes `Data` / `Daten`).
2. **Dynamic sub-tabs inside `Data` ([db_view.slint](../../crates/svelo-desktop-ui/ui/db_view.slint)):**
   - Existing datastore engine sub-tabs (`elasticsearch`, `postgresql`, `mysql`,
     …, `tables without datastore`) remain unchanged, except relational table
     rows gain an inline ODCS badge (`Contract: <name> v<ver> · <status>`) and
     inline drift/writer indicators.
   - **`Data Contracts` sub-tab (Phase 1, shown only when ODCS files exist):**
     contract list, schema/property table, owner/team, read-only quality/SLA
     rules, matched tables/consumers, drift findings, and click-to-open
     `file:line` in editor.
   - **`Semantic Models` sub-tab (Phase 2, shown only when Ossie files exist):**
     reuses the 3-pane visual pattern of [es_class.slint](../../crates/svelo-desktop-ui/ui/es_class.slint)
     (left: model/dataset/metric list with filter; center: canvas with dataset
     boxes, join relationship arrows with cardinality, and links to backing
     tables/ODCS contracts; right: detail inspector with metric SQL,
     `ai_context` and click-to-source).
3. **`Services` tab ([services_sections.slint](../../crates/svelo-desktop-ui/ui/services_sections.slint)):**
   - Broaden the existing `API contracts` disclosure to `Contracts` with
     grouped subsections **API (OpenAPI / GraphQL)** and **Data (ODCS)**,
     including baseline breaking-change summaries.
   - Render ODCS-backed cross-service table reads as labeled data-contract
     edges in the service topology.
4. **`Domain` tab ([domain_view.slint](../../crates/svelo-desktop-ui/ui/domain_view.slint)):**
   - Keep the DDD domain view strictly separate from OLAP semantic models.
   - Show only a lightweight **cross-reference** in an entity's detail panel
     when its mapped table is covered by an ODCS contract or an Ossie dataset.

#### 5.2 arc42 documentation (`archguard-report`)

- **Chapter 3 (Context & Scope):** list ODCS contracts as declared data
  interfaces alongside OpenAPI and GraphQL.
- **Chapter 8 (Crosscutting Concepts) & Chapter 12 (Glossary):** emit ODCS
  domains/classifications and Apache Ossie metric/dataset definitions
  (`description`, `ai_context`) as repo-backed glossary entries.
- **Chapter 10 (Quality Requirements):** list declared ODCS SLAs and quality
  assertions as static evidence (labeled as declared, not measured at runtime).

#### 5.3 CLI and MCP (`archguard-cli`, `archguard-mcp`)

- `archguard contracts` includes the ODCS section automatically (plus
  `--odcs-baseline`); `archguard services` carries counts, summaries and
  findings (omitted when empty).
- MCP `api_contracts` / `service_topology` expose paginated (4-KiB bounded)
  ODCS and Ossie summaries and details by ID.
- **MCP `change_context`:** when an agent inspects files containing entity
  mappings or SQL migrations for table `T`, `change_context` surfaces linked
  ODCS contracts (owner, status, SLA, consumers) and Ossie datasets/metrics
  that reference `T`.

### 6. Crate placement

- **Phase 1 (ODCS)** starts inside `archguard-services` (Layer 2, next to
  `service_tables*.rs` and `graphql_contracts.rs`, reusing `yaml_guarded.rs`
  and `sqlparser`), with shared data types in `archguard-core`. No `Cargo.lock`
  change and no new workspace edge in `scripts/checks/check_architecture.py`
  are required for Phase 1.
- If Phase 1 + Phase 2 together grow beyond ~2 500 LOC or attract further data
  standards (such as ODPS or dbt semantic models), extract them into a dedicated
  Layer 2 crate `archguard-data-contracts` following the pattern of
  [ADR 0025](0025-search-crate.md) and update `ARCHITECTURE.md` §3.2 and
  `check_architecture.py`.

## Alternatives

- **New top-level `Contracts` or `Semantic` tab in the desktop UI.** Rejected:
  the view bar already holds 13 tabs, and repositories without ODCS/Ossie would
  see permanently dimmed tabs. Renaming `Database` to `Data` with dynamic
  sub-tabs keeps navigation compact and groups all data artifacts together.
- **Merge Apache Ossie into the `Domain` tab.** Rejected: [ADR 0022](0022-domain-view.md)
  models operational code flows (screens, commands, aggregates, state machines,
  events, role simulation). Analytical SQL metrics and warehouse joins belong
  next to tables and data contracts, with only a cross-reference to domain
  entities.
- **Fail `archguard check` on drift findings immediately.** Rejected: schema
  matching between static DDL/ORM code and external warehouse contracts can
  have partial coverage (e.g., views, dbt transformations, dynamic migrations).
  Following [ADR 0023](0023-elasticsearch-artifacts.md), findings stay in
  topology/contracts first; opt-in `[rules]` gate promotion can be added once
  false-positive rates are measured on real repositories.
- **Require explicit `archguard contracts --odcs <file>` import like OpenAPI.**
  Rejected: ODCS and Ossie files live in the repository alongside code and
  migrations; discovery without configuration matches ArchGuard's core
  principle and GraphQL's design in [ADR 0014](0014-graphql-contracts.md).
- **Implement Apache Ossie before ODCS.** Rejected: Ossie is still incubating
  (pre-1.0) with evolving schema fields, whereas ODCS v3.2 is mature and
  immediately unlocks shared-table disambiguation and contract drift on
  existing ADR 0012 data.

## Consequences

- Repositories without ODCS or Ossie files see zero UI clutter (no extra
  sub-tabs) and byte-identical CLI/MCP/golden output.
- Renaming `Database` → `Data` updates user-facing labels and translations
  (`archguard-desktop-ui` `.po`/`.slint` strings) and documentation
  screenshots/guides; persisted pane state remains backward-compatible.
- Static correlation between ODCS/Ossie and ADR 0012 tables is bounded by what
  ADR 0012 can extract (e.g., views or warehouse-only tables built outside the
  analyzed repo remain unmatched and are flagged as incomplete/unmatched rather
  than guessed, unless analyzed together via a Project Set).
- Because Apache Ossie is pre-1.0, Phase 2 must isolate schema version handling
  behind a small versioned adapter so upcoming `0.2.x` / `1.0` changes stay
  localized.

## Open points

- Exact `[rules]` opt-in keys for promoting ODCS breaking changes or
  `contract_undeclared_writer` into `archguard check` in a follow-up phase.
- Whether dbt-native semantic models (`semantic_models:` alongside `osi/`
  files) should share the Phase 2 internal model as a second reader.
- Whether Bitol **ODPS** (Open Data Product Standard) warrants a thin grouping
  layer above ODCS contracts once ODCS is in use.

## History

- **2026-12-07:** Proposed and accepted after design review covering ODCS v3.2.0
  and Apache Ossie (incubating).
