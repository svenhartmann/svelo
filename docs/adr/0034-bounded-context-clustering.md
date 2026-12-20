# ADR 0034: Monolith decomposition and Conway's-Law clustering (bounded-context proposals)

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already extracts four independent evidence streams that teams rely on
when planning a monolith decomposition or modularizing a tangled codebase:

1. **Static dependency graph** (`archguard-core::Graph`, `Cut`, `aggregate`)
   with exact import-reference totals, SCCs and Lakos metrics (`CCD`/`ACD`/`NCCD`).
2. **Git co-change history** (`archguard-engine::co_change`,
   `review_sources::collect_git_history`), capturing evolutionary coupling over
   a bounded commit window.
3. **Static SQL table definitions and read/write accesses**
   ([ADR 0012](0012-datastore-tables.md), `archguard-services::service_tables`
   and `service_table_access`), mapping source files to relational tables and
   `read`/`write` modes.
4. **Team ownership declarations** (`archguard-engine::ownership`), resolving
   local `CODEOWNERS` rules to source files and cross-owner dependencies.

In addition, ArchGuard provides **virtual refactoring simulation**
(`archguard-analysis::simulate`, [ADR 0011](0011-desktop-simulation.md)),
where a frozen `Vec<SimOp>` (`cut_edge`, `move_node`, `merge`) is applied to an
in-memory graph clone to preview before/after `SCC` counts, `ACD` and layer
violations across CLI (`archguard simulate`), MCP (`simulate`) and the desktop
Graph view.

However, two gaps remain when an architect asks *"where are the natural bounded
contexts in this monolith, and what breaks if we split along them?"*:

1. **No multi-signal boundary synthesis.** Existing `archguard cohesion` only
   finds disconnected components inside a single package, and `archguard
   co-change` intentionally excludes pairs that already have static imports.
   Nothing combines static dependencies, evolutionary co-change and shared SQL
   tables into candidate bounded contexts, warns which database tables would
   become cross-context **shared tables**, or evaluates **Conway's-Law
   alignment** against `CODEOWNERS`.
2. **No bridge from decomposition proposals into simulation.** Architects cannot
   take a proposed boundary directly into `archguard simulate` or the desktop
   simulation strip to measure the structural impact (`SCCs`, `ACD`, layer
   rules) before touching code.

## Decision

Introduce deterministic **multi-signal bounded-context clustering and
Conway's-Law analysis** across `archguard-analysis`, `archguard-engine`,
`archguard-cli`, `archguard-mcp` and `archguard-desktop`, connected directly to
the existing `SimOp` virtual refactoring simulation.

### 1. Epistemic honesty: structural hypotheses, never ground truth

- Every report, CLI rendering, MCP payload and desktop panel explicitly labels
  proposed clusters as **structural hypotheses** (`kind: "structural_hypothesis"`),
  never verified domain boundaries or ground truth.
- **Missing signals are excluded, never fabricated as zero coupling.** Each of
  the four signals carries an explicit `SignalStatus` (`available`, `partial`,
  `unavailable`, `disabled`), its `configured_weight`, its `effective_weight`,
  pair count and diagnostic reason. When a signal is `unavailable` or `disabled`
  (e.g. no `.git` directory, no `CODEOWNERS` file, no SQL table evidence), its
  effective weight is set to `0.0` and the remaining active signals are
  renormalized to sum to `1.0`.
- Clustering is exploratory and advisory: it **never** fails `archguard check`,
  and commands that do not invoke decomposition produce byte-identical output.

### 2. Multi-signal evidence model and lifting onto the analyzed `Cut`

Clustering runs on the visible nodes $V$ of a valid `Cut` (default:
`Cut::at_depth(graph, config.modules.depth)`, optionally scoped via `--within`,
`--depth` or `--level file`). By the `Cut` invariant (`archguard-core/src/view.rs`),
every real source file maps to a unique visible ancestor-or-self; package
pseudo-files (`…/*`) are excluded from file-signal lifting.

Between distinct visible nodes $u, v \in V$, up to four normalized undirected
affinity signals $s_k(u, v) \in [0, 1]$ are combined:

1. **Static code dependencies (`static_dep`, mandatory, default weight `0.50`):**
   Sum bidirectional `Edge::weight()` totals $r(u, v) = w(u \to v) + w(v \to u)$
   and apply log damping $s_{\text{static}}(u, v) = \ln(1 + r(u, v)) / \max \ln(1 + r)$
   so one barrel or generated file cannot drown out normal module coupling
   (consistent with `cuts.rs`).
2. **Git co-change (`co_change`, optional, default weight `0.25`):**
   Collected via `review_sources::collect_git_history` with the existing bounds
   (`MAX_COMMITS`, `MAX_LOG_BYTES`, `MAX_FILES_PER_COMMIT = 100`,
   `MAX_PAIR_OCCURRENCES = 1_000_000`, `MAX_CANDIDATE_PAIRS = 100_000`). Unlike
   `archguard co-change`, pairs that *also* carry static imports are **retained**
   because co-changing statically coupled modules strengthen bounded-context
   cohesion. Each commit's touched files are deduplicated onto visible `Cut`
   nodes before counting pairs so a commit touching many files inside one module
   does not inflate pair weights. Pairs meeting `min_shared` (default `3`) score
   by Jaccard similarity $J(u, v) = \text{shared}(u, v) / (\text{touched}(u) + \text{touched}(v) - \text{shared}(u, v)) \in (0, 1]$.
3. **Shared SQL table accesses (`shared_tables`, optional, default weight `0.25`):**
   Projected from `archguard-services` (`datastores.tables` and
   `datastores.accesses`) by mapping each `ServiceEvidence.file` to its visible
   `Cut` node using ADR 0012's normalized `(schema, table)` key rule (schema
   counts only when both sides declare one). For shared tables
   $T_{uv} = T_u \cap T_v$, mutable sharing (write–write or write–read) scores
   `1.0` per table and read–read/declaration-only sharing scores `0.5`, divided
   by $|T_u \cup T_v|$ so $s_{\text{tables}}(u, v) \in [0, 1]$.
4. **Team ownership / `CODEOWNERS` (`ownership`, optional, default weight `0.0`):**
   By default, `CODEOWNERS` serves as a **Conway's-Law evaluation metric**
   rather than a clustering input, avoiding confirmation bias that merely
   reproduces today's org chart instead of exposing misaligned team boundaries.
   Architects may opt in to team-weighted clustering (`--weight-ownership` /
   `include_ownership`), using Jaccard overlap of owning teams
   $|O_u \cap O_v| / |O_u \cup O_v| \in [0, 1]$.

Active signals combine into one undirected edge weight:

$$w(u, v) = \sum_{k \text{ active}} \hat{w}_k \cdot s_k(u, v), \qquad \hat{w}_k = \frac{w_k}{\sum_{j \text{ active}} w_j}$$

### 3. Deterministic modularity clustering (`archguard-analysis`)

The clustering engine lives in `archguard-analysis` (Layer 1, depending only on
`archguard-core`) and uses **deterministic Leiden-refined Louvain modularity
optimization**:

- **Zero randomness, canonical indexing:** Visible nodes are sorted
  lexicographically by `node.name` into dense indices `0..N` with sorted
  adjacency lists (`Vec<Vec<(usize, f64)>>`). Two runs on identical inputs
  produce bit-for-bit identical output regardless of insertion order or platform.
- **Objective:** Newman–Girvan modularity $Q$ with tunable resolution parameter
  $\gamma \in [0.25, 4.0]$ (default `1.0`; higher values yield finer contexts,
  lower values yield coarser macro-contexts).
- **Local moving pass:** Sweeps nodes in canonical order `0..N`, using a
  pre-allocated scratch buffer (`O(V + E)` per sweep, zero per-node heap
  allocations). A move requires $\Delta Q > 10^{-12}$. Ties within $10^{-12}$
  prefer keeping the current community, then the target community whose
  lexicographically smallest original member name is smallest.
- **Connectivity refinement (Leiden guarantee):** After local moving converges
  at each level, deterministic BFS/DFS over intra-community edges splits any
  internally disconnected community so every bounded-context hypothesis is a
  single connected component.
- **Super-graph contraction & anti-stall caps:** Communities contract into
  super-nodes sorted by smallest member name and iterate up to `MAX_LEVELS = 16`
  and `MAX_LOCAL_SWEEPS = 50` per level. Reaching a cap records
  `converged: false` with an explicit diagnostic rather than stalling.
- **Isolated nodes:** Nodes with zero incident weight across all active signals
  are never forced into an arbitrary cluster; they are listed separately in
  `unassigned_nodes` with an explicit explanation.
- **Stable IDs and ordering:** Clusters receive deterministic IDs `bc-1`,
  `bc-2`, … sorted by member count descending, then smallest member name
  ascending. Each cluster carries a heuristic `label` derived from the longest
  common path prefix of its members (or hub top segment when mixed).

### 4. Per-cluster explainability, shared-table warnings and Conway's Law

Every `ClusterProposal` explains **why** its members were grouped and **what
risks** arise if the boundary is extracted:

- **Cohesion vs. coupling:** `internal_weight`, `external_weight`,
  `cohesion_ratio`, per-signal weight breakdown (`static_dep`, `co_change`,
  `shared_tables`, `ownership`), global `modularity_q`, and the sorted list of
  static `cut_edges` crossing the boundary (with exact `ref_count` and
  `count_is_lower_bound`).
- **Database table ownership & shared-table warnings:**
  - `owned_tables`: tables touched exclusively by members of this cluster.
  - `shared_tables` (and report-level `shared_tables: Vec<CrossClusterSharedTable>`):
    every table touched by two or more distinct clusters emits an explicit
    warning naming the table, schema, participating clusters and `read`/`write`
    modes (severity `high` when any cross-cluster write occurs, `medium` for
    read-only sharing).
- **Conway's-Law alignment (`ClusterOwnershipAlignment` & `ConwaySummary`):**
  - When `CODEOWNERS` is `available` or `partial`, reports per-cluster
    `owned_files`, `unowned_files`, sorted team `owners[]` with file counts and
    shares, `team_count`, `dominant_owner` and classification:
    - `aligned`: 1 owner, or dominant owner share ≥ 80%
    - `shared`: 2 owners, or dominant owner share in [50%, 80%)
    - `fragmented`: ≥ 3 owners with dominant owner share < 50%
    - `unknown`: no owned files mapped in this cluster
  - Also reports `cross_cluster_owner_splits`: teams whose owned modules are
    scattered across multiple proposed bounded contexts.

### 5. Seamless bridge into virtual simulation (`Vec<SimOp>`)

Without altering the frozen `SimOp` JSON wire contract (`cut_edge`, `move_node`,
`merge` in `crates/archguard-analysis/src/simulate.rs`), clustering produces
validated, ready-to-run simulation plans and precomputed `SimDelta` previews:

1. **Boundary-cut plans (default, works on every graph):**
   - Per-cluster extraction (`cluster.extraction_sim`): one `SimOp::CutEdge`
     for every static directed dependency crossing the cluster's boundary, paired
     with its `SimDelta` (`acd_before/after`, `scc_count_before/after`,
     `resolved_findings`, `introduced_findings`).
   - Full decomposition (`decomposition_sim`): all static edges crossing between
     distinct clusters.
2. **Re-homing move plans (`rehome_sim`, optional when valid):**
   - When a cluster has a dominant existing `NodeKind::Module` parent in `Graph`
     (e.g. `billing`), emits `SimOp::MoveNode { node, new_parent }` for cluster
     members currently living outside that parent, validated by a dry-run
     `apply_ops` so name collisions or invalid targets are never emitted.
   - Clusters spanning unrelated roots without an existing anchor module report
     empty `rehome_ops` with an explanatory note (new virtual container creation
     remains an explicit open point for `SimOp` v2).

### 6. Presentation across ArchGuard surfaces

#### 6.1 CLI (`archguard-cli`)

Add a dedicated subcommand **`archguard decompose [PFAD]`**:

- Formats: `--format text|json` (default `text`).
- Tuning & scope: `--resolution <FLOAT>` (default `1.0`), `--since <WINDOW>`,
  `--min-shared <N>` (default `3`), `--within <MODULE>`, `--depth <N>`,
  `--level <module|file>`.
- Signal controls: `--weight-static`, `--weight-cochange`, `--weight-tables`,
  `--weight-ownership` (default `0.0`), `--no-git`, `--no-tables`,
  `--no-ownership`.
- Simulation bridge: `--cluster <ID>` (focus on one cluster),
  `--emit-ops <FILE>` (writes frozen `Vec<SimOp>` JSON directly consumable by
  `archguard simulate --ops <FILE>`), `--ops-mode boundary-cuts|rehome`
  (default `boundary-cuts`).

#### 6.2 MCP (`archguard-mcp`)

Add read-only tool **`suggest_boundaries`** with strict 4-KiB byte-budget
enforcement (`budget::enforce`) and revision-bound continuations
(`expected_revision`):

- **Overview mode (`cluster_id` omitted):** returns `epistemic_note`,
  `modularity_q`, `signals[]`, `conway_summary`, `shared_table_count`,
  `unassigned_count`, `decomposition_sim` summary, and paginated compact cluster
  summaries (`id`, `label`, `member_count`, `sample_members[<=5]`,
  `cohesion_ratio`, `cut_edge_count`, `shared_table_count`, `alignment`,
  `team_count`).
- **Drill-down mode (`cluster_id: "bc-1"`):** returns paginated `members`, top
  `cut_edges`, `owned_tables` count/sample, `shared_tables` warnings, team
  `ownership` breakdown, `extraction_sim` (`SimDelta`), and `sim_ops`
  (`Vec<SimOp>`) ready to pass directly to MCP `simulate`.
- Registered in `development_guide` so agents discover the
  `suggest_boundaries` → `simulate` workflow.

#### 6.3 Desktop UI (`archguard-desktop` & `archguard-desktop-ui`)

To avoid adding another top-level tab to
[app.slint](../../crates/svelo-desktop-ui/ui/app.slint), integrate
clustering directly into the existing **Graph** view where virtual simulation
already lives ([ADR 0011](0011-desktop-simulation.md)):

- Add **`Clusters`** as the 4th Explorer sub-tab (`explorer-tab == 3`) beside
  `Modules | Cycles | Review` in
  [graph_view.slint](../../crates/svelo-desktop-ui/ui/graph_view.slint),
  backed by a dedicated `clusters.slint` component and `graph_ui/clusters.rs`.
- Compute asynchronously on a worker thread on first visit to `Clusters` (or
  when tuning resolution / signal toggles), cached per document and invalidated
  on `"Analyze again"`, so opening a project incurs zero extra latency.
- Display the structural-hypothesis banner, active/excluded signal pills (with
  effective weights), modularity $Q$, Conway's-Law summary, clickable cluster
  list and scrollable detail inspector (members with click-to-reveal in
  Tree/Network, cut edges, owned vs. shared-table warnings, team ownership
  shares).
- Provide **"Simulate boundary"**, **"Simulate full split"** and (when valid)
  **"Simulate re-homing"** buttons that load the proposal's `Vec<SimOp>` into
  `Simulation.pending` and enable `Simulation.on = true`, reusing the exact
  Apply / Undo / Clear / Export / Scenarios workflow of `SimStrip`.

### 7. Crate placement

No new workspace crate and no change to `scripts/checks/check_architecture.py`
are required:

- **Layer 1 (`archguard-analysis`):** pure deterministic clustering engine,
  explainability metrics, shared-table/Conway evaluators and `SimOp` bridge
  (`crates/archguard-analysis/src/clustering/`).
- **Layer 2 (`archguard-engine`):** signal collection and `Cut`-projection
  orchestration (`crates/archguard-engine/src/clustering.rs`), combining
  `Graph`, `review_sources`, `archguard-services` and `ownership`.
- **Layer 3 (`archguard-cli`, `archguard-mcp`, `archguard-desktop`,
  `archguard-desktop-ui`):** thin surface adapters over the engine façade.

## Alternatives

- **Expose clustering under `archguard suggest --clusters` instead of
  `archguard decompose`.** Rejected: `archguard suggest` is strictly a
  cycle-remediation command (`--cycle`, `--max`, `--plans`) backed only by
  static cycle findings. Adding 10+ multi-signal clustering flags
  (`--resolution`, `--since`, `--min-shared`, `--weight-*`, `--emit-ops`,
  `--ops-mode`) with mutual `conflicts_with` guards would overload `--help` and
  conflate two distinct workflows. A top-level `archguard decompose` matches
  ArchGuard's sibling commands (`cohesion`, `co-change`, `ownership`,
  `patterns`, `simulate`).
- **Use stochastic Louvain or randomized Leiden / spectral clustering.**
  Rejected: ArchGuard requires byte-identical deterministic outputs across runs
  and platforms (ARCHITECTURE.md Kap. 12). Spectral clustering also introduces
  heavy linear-algebra dependencies (`nalgebra`/`faer`), whereas deterministic
  Leiden-refined Louvain needs zero new crates and runs in $O(V + E)$ per sweep.
- **Include `CODEOWNERS` with a positive weight by default.** Rejected: forcing
  team boundaries into the default clustering objective reproduces the current
  org chart and hides Conway's-Law friction. Treating `CODEOWNERS` as an
  evaluation metric by default — with explicit opt-in weighting — supports both
  Inverse Conway discovery and team-constrained modularization.
- **Add a new `SimOp::CreateModule` variant to move arbitrary clusters into a
  brand-new synthetic package.** Rejected for Phase 1: `SimOp`'s JSON wire
  format is explicitly frozen across CLI, MCP, desktop export and saved
  scenarios. Emitting `SimOp::CutEdge` for boundary decoupling and validated
  `SimOp::MoveNode` for anchor-parent re-homing delivers immediate simulation
  value with zero breaking changes.
- **Add a new top-level `Decompose` tab in the desktop UI.** Rejected: the view
  bar already carries 13+ top-level tabs, and decomposition proposals are
  tightly coupled to Graph exploration and `SimStrip`. Placing `Clusters` inside
  `Graph → Explorer` keeps navigation compact and connects proposals directly to
  interactive simulation.

## Consequences

- Monolith decomposition proposals become reproducible, auditable and directly
  testable in virtual simulation without mutating source files or breaking the
  frozen `SimOp` contract.
- Running `archguard decompose` invokes Git log and static SQL table scanning
  when enabled; users on large monorepos can disable individual optional signals
  (`--no-git`, `--no-tables`, `--no-ownership`) or scope via `--within`.
- Because `service_table_access` and `service_tables` cover statically literal
  SQL/ORM declarations (ADR 0012), dynamically constructed SQL queries remain
  unmapped and are flagged via the `shared_tables` signal status (`partial`)
  rather than claimed absent.
- Adding a 4th Explorer sub-tab (`Clusters`) requires narrow-width layout
  verification in `graph_view.slint` and translation entries in
  `archguard-desktop-ui`.

## Open points

- Whether a future `SimOp` v2 (`create_module` / `group_virtual`) is worth
  introducing to simulate moving disparate top-level modules into a brand-new
  bounded-context container that does not yet exist in the repository tree.
- Whether `archguard decompose --emit-target-model` should export a draft
  `[architecture.model]` TOML skeleton for `archguard architecture` once users
  validate the clustering quality on real monoliths.
- Whether domain-model signals (ADR 0022 entities/aggregates/events) or ODCS
  data-contract domains (ADR 0027) should be added as optional 5th/6th signals
  in a follow-up phase.

## History

- **2026-12-08:** Proposed for multi-signal bounded-context clustering,
  Conway's-Law evaluation and `SimOp` simulation integration.
