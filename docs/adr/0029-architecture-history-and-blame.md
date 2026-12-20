# ADR 0029: Architecture history, retroactive sampling, and Git blame for findings

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already provides point-in-time snapshots (`archguard snapshot` /
`archguard trend` in [snapshot.rs](../../crates/svelo-engine/src/snapshot.rs)),
read-only two-point Git comparisons (`archguard check --base`, `archguard diff`,
[comparison.rs](../../crates/svelo-engine/src/comparison.rs),
[staged.rs](../../crates/svelo-engine/src/staged.rs)), and Git churn /
co-change signals ([review_sources.rs](../../crates/svelo-engine/src/review_sources.rs),
[co_change.rs](../../crates/svelo-engine/src/co_change.rs)).

Two major temporal questions remain unanswered when adopting ArchGuard on an
existing repository:

1. **Cold-start blindness in trends.** The Start tab's health sparkline
   ([start_ui/kpis.rs](../../crates/svelo-desktop/src/start_ui/kpis.rs)) and
   `archguard trend` only show points recorded *after* ArchGuard was introduced
   and `archguard snapshot` was run repeatedly. Teams onboarding a multi-year
   codebase immediately ask: *"Has our coupling been getting worse or better over
   the last 12 months, and when did this tangle start?"* — even though the full
   history is already sitting in local `.git`.
2. **Root-cause attribution for structural findings.** `archguard check --base`
   tells you whether a finding is new relative to one reference, and `git blame`
   only tells you who last edited a single line of a single file. Neither answers
   *"Which exact commit closed cyclic SCC `scc-1`, introduced the layer violation
   `domain -> infra`, or turned `orders` into a shared table?"* — especially when
   a cycle is formed by adding one innocent-looking import in an unrelated file.

At the same time, mining local Git history carries well-known operational and
epistemic hazards: mutating the user's working tree or `.git/worktrees`, running
untrusted Git hooks or compiler helpers on historical commits, unbounded runtime
on large repositories, and presenting binary-search guesses as certainty when
history is shallow, merged, renamed, or oscillating.

## Decision

Introduce **retroactive architecture history sampling (`archguard history`)** and
**architecture bisect (`archguard blame-cycle` / `archguard blame-finding`)** as
read-only Git-object analyses in `archguard-engine`, surfaced across the CLI,
MCP server, and Desktop UI without adding a new top-level tab or external
dependencies.

### 1. Read-only Git materialization without worktree mutation

Reusing the hardened launcher in [git_cmd.rs](../../crates/svelo-engine/src/git_cmd.rs)
and the blob-extraction pattern of [comparison.rs](../../crates/svelo-engine/src/comparison.rs):

- **Never use `git checkout`, `git worktree add`, or shell invocation.**
  `git worktree add` mutates `.git/worktrees/`, leaves stale metadata on crash,
  triggers checkout filters unless suppressed, and fails on read-only `.git`
  directories. Instead, historical trees are materialized exclusively through
  `git --literal-pathspecs ls-tree -r -z --full-tree <commit>` paired with a
  single `git cat-file --batch` stream into a process-private
  `tempfile::tempdir()`.
- **Incremental tree-diff updates across commits.** For multi-point sampling and
  bisect probes, one temporary directory is reused across commits within a run:
  each step diffs the desired `(path -> (mode, oid))` map against the currently
  materialized map, deletes removed paths, and fetches only added or modified
  blobs through `cat-file --batch`. This keeps large repositories fast while
  enforcing the exact same bounds (`MAX_TREE_BYTES = 32 MiB`,
  `MAX_SNAPSHOT_FILES = 100_000`, `MAX_SNAPSHOT_BYTES = 256 MiB`) and path
  safety guards (`Component::Normal` only, NTFS/HFS `.git`/`git~1` rejection,
  `.archguard` cache exclusion, skipping symlinks `120000` and submodules
  `160000`).
- **Command-injection hardening.** Every Git call runs directly via
  `git_cmd::git` (no shell; strips `GIT_DIR`/`GIT_WORK_TREE` et al.; disables
  fsmonitor, GPG, and implicit bare repos), passes `--no-ext-diff --no-textconv
  --no-show-signature`, terminates option parsing with `--end-of-options` / `--`,
  validates `--since` via `validate_review_since`, and pins refs once via
  `git rev-parse --verify --end-of-options <ref>^{commit}` (40/64 hex chars).

### 2. Fast, safe, honest historical analysis mode

- **No compiler helpers by default.** Running `javac`, `dotnet`, `tsc`, or
  `rust-analyzer` on historical commits is slow, fragile (missing historical
  dependencies or SDK versions), and increases attack surface. Historical
  sampling and bisect run pure static import/syntax extraction
  (`pipeline::walk_files` + `pipeline::build_graph_named` + `FileScans::collect`)
  under the **current effective policy** (declared `archguard.toml`, frozen
  `modules.depth`, frozen/declared layers — identical to `comparison.rs`), so
  all points share one comparable zoom and rule baseline.
- **Explicit `unmeasured` markers.** Every historical snapshot and report
  records `semantic_status = "unmeasured"` (compiler call/supertype edges not
  projected; Martin A/I zones remain `None`/`unmeasured`; imported coverage and
  nested Git churn are omitted so `HealthIndex` is computed deterministically
  from static structural KPIs only: tangledness, hub Gini, and SDP violations).
  Zero detected cycles in historical mode is explicitly documented as not
  proving absence of call-graph cycles.
- **Optional service topology (`--include-services`).** Off by default for speed.
  When enabled (or automatically when blaming a `--shared-table`), static
  `archguard_services::analyze_services` runs on the materialized snapshot to
  record service count, service-edge count, and shared tables.

### 3. Retroactive history sampling (`archguard history`)

- **Sampling strategies (`--step`):**
  - `month` (default) / `week`: walks `--first-parent` commits within `--since`
    (default `12.months`, up to `--ref` defaulting to `HEAD`, scan cap `20_000`
    commits) and picks the latest commit in each UTC calendar month (`YYYY-MM`)
    or ISO week (`YYYY-Www`), always keeping the tip commit if within budget.
  - `tag`: reachable tags under `refs/tags/` within `--since`, ordered by commit
    timestamp, plus the tip commit when newer than the newest tag.
  - `commit`: commits along `--first-parent`, evenly downsampled when exceeding
    `--max-points` (always retaining first and last, setting `downsampled: true`).
- **Hard budget & resumability:** `--max-points` defaults to `24` (hard ceiling
  `200`; MCP cap `24`). Sampling accepts an `AtomicBool` cancel flag and a
  progress callback (`current`, `total`, `commit_sha`, `date`, `cache_hit`).
  Because each completed point is persisted atomically before moving to the next,
  cancelling mid-run preserves all finished points and re-running resumes with
  instant cache hits.
- **Captured metrics per point:** commit timestamp (UTC), full + short SHA,
  optional tag, sanitized commit subject, `HealthIndex` (score, level, parts),
  `nodes`, `edges`, `sccs`, `largest_scc`, `cyclic_nodes`, `acd`, `nccd`,
  `layer_violations`, `cycle_hashes`, `semantic_status`, and optional
  `services_summary` (`services`, `service_edges`, `shared_tables`,
  `shared_table_names`).
- **Per-commit failure tolerance:** If an individual historical commit exceeds
  snapshot size limits or fails extraction, it is recorded with
  `status: "skipped"` and a diagnostic reason rather than aborting the run or
  inventing zero values.

### 4. Unified cache compatible with `snapshot.rs` and `archguard trend`

To let `archguard trend` and the Start tab's `ScoreHistory` sparkline benefit
immediately from retroactive sampling without breaking existing snapshots or
golden files:

1. **Backward-compatible `Snapshot` extension (`schema_version` stays `1`):**
   Add optional `#[serde(default, skip_serializing_if = "Option::is_none")]`
   fields to `Snapshot` in [snapshot.rs](../../crates/svelo-engine/src/snapshot.rs):
   `origin` (`manual` | `git_history`), `commit_sha` (full hex), `config_hash`
   (SHA-256 of effective policy + extractor schema + `include_services`),
   `cyclic_nodes`, `layer_violations`, `semantic_status`, `commit_subject`, and
   `services_summary`. Existing `archguard snapshot` files remain byte-identical
   when omitted.
2. **Deterministic cache file naming under `.archguard/history/`:**
   Retroactive points are written atomically (no-follow `O_NOFOLLOW` temp+rename,
   mirroring [cache.rs](../../crates/svelo-engine/src/cache.rs)) as
   `hist-<commit_ts>-<short_sha>-<config_hash_8>.json`.
   - `snapshot::read_snapshots` already reads every parseable `*.json` in
     `.archguard/history/` and sorts ascending by `snapshot.timestamp` (which
     holds the commit timestamp for retroactive entries), so `archguard trend`
     and `StartData` immediately display the backfilled timeline.
   - Cache lookup checks `(commit_sha, config_hash)` before any Git extraction,
     preventing duplicates on re-run or resume.
   - A config-aware reader (`read_snapshots_for_config`) deduplicates by
     `commit_sha` and filters to the active `config_hash` (while retaining
     manual snapshots) so changing `modules.depth` never mixes incompatible
     metric series in charts.
3. **Compact replay frames under `.archguard/history/frames/`:**
   Visual time-lapse playback requires module nodes, edges, and SCC/layer status
   per historical commit, which would bloat `Snapshot` JSONs. Storing compact
   `HistoryFrame` documents (bounded ≤ 4 MiB each) as
   `.archguard/history/frames/<commit_sha_16>-<config_hash_8>.json` keeps them
   completely invisible to `snapshot::read_snapshots` (non-recursive directory
   scan skipping non-`.json` entries) while giving the Desktop UI instant
   offline scrubbing.

### 5. Architecture bisect (`archguard blame-cycle` / `archguard blame-finding`)

- **Supported targets:**
  - **Cycle / SCC (`blame-cycle` or `blame-finding --cycle <id|hash>` / `--edge <from>-><to>`):**
    Resolves an active finding ID (e.g. `scc-1`) against the target ref to its
    `cycle_hash` and member set, or accepts a raw hash or directed edge.
    Supports explicit match semantics (`--match exact|edge|overlap`):
    - `exact` (default for `--cycle`): exact `cycle_hash` membership; also checks
      parent `k-1` for a smaller cyclic subset (`predecessor_cycle`) so growing
      SCCs are reported honestly ("SCC expanded from `{a,b}` to `{a,b,c}` at
      commit `k`").
    - `edge` (default for `--edge A->B`): edge `A -> B` exists and lies inside a
      cyclic SCC.
    - `overlap`: any cyclic SCC containing ≥ 2 members of the target set.
  - **Layer violation (`blame-finding --layer-violation <from>-><to>`):**
    Directed pair `(from, to)` present in `check_layer_pairs(&view, &config.layers)`.
  - **Shared table (`blame-finding --shared-table <[schema.]table>`):**
    Normalized table present in `datastores.shared` (≥ 2 accessing services).
- **Endpoint validation & binary search:**
  - Builds the first-parent commit sequence `commits[0..M]` between `--since`
    (or `--from <ref>`) and `--to <ref>` (default `HEAD`), capped at
    `MAX_BISECT_COMMITS = 5_000` and probe budget `--max-probes` (default `30`,
    ceiling `100`, MCP ceiling `25`).
  - Checks endpoints first: if absent at `to` (e.g., introduced only in the
    dirty working tree), returns `status: "uncommitted_or_absent_at_head"`; if
    already present at `commits[0]`, returns `status: "pre_existing"` (flagging
    shallow clone if applicable).
  - Runs binary search (`O(log M)` probes), consulting `.archguard/history/`
    snapshots/frames as a free cache before extracting commits, converging on
    the transition pair `(commits[k-1], commits[k])`.
- **Non-monotonic / oscillating history & honest evidence:**
  - Before binary search, cached history points inside the window are inspected:
    if an earlier point has the finding and a later point does not (`1 -> 0 -> 1`),
    oscillation is flagged immediately (`monotonicity: "non_monotonic_oscillating"`).
  - `--mode linear` evaluates commits sequentially (within `--max-probes` or
    evenly sampled with explicit notice) to list all `introduced` / `resolved` /
    `reintroduced` transitions.
  - Default `--mode binary` states its monotonicity assumption explicitly in
    `limitations` and marks the found commit as the exact transition
    (`confidence: "exact_transition"`), or `"bounded_range"` when unreadable
    commits sit inside the final interval (`uncertain_commits[]`).
  - **Merge commits:** If `commits[k]` has `≥ 2` parents, ArchGuard reports the
    mainline merge commit AND drills into the merged branch commits (`p1..p2`)
    within the remaining probe budget. If the finding is absent on all parents
    and present only on the merge commit itself, it reports
    `introduction_kind: "merge_interaction"`.
  - **Commit & edge attribution:** Computes edge changes between `parent` and
    `culprit` (reusing `staged.rs`'s edge-diff logic) to surface exact added or
    modified edges (`from`, `to`, `file`, `line`, `raw`) and touched files. When
    a target module did not exist at the parent path, an explicit
    `module_created_or_renamed_at_commit` gap is emitted rather than hiding
    rename ambiguity.

### 6. Presentation across ArchGuard surfaces

#### 6.1 CLI (`archguard-cli`)

- `archguard history [PATH] [--since 12.months] [--step month|week|tag|commit] [--max-points 24] [--ref HEAD] [--include-services] [--no-cache] [--format table|json]`
- `archguard blame-cycle [PATH] (--cycle <ID|HASH> | --edge <FROM>-><TO>) [--match exact|edge|overlap] [--since 12.months | --from <REF>] [--to HEAD] [--mode binary|linear] [--max-probes 30] [--format text|json]`
- `archguard blame-finding [PATH] (--cycle <ID|HASH> | --edge <FROM>-><TO> | --layer-violation <FROM>-><TO> | --shared-table <TABLE>) [same range/mode/format flags]`

#### 6.2 Desktop UI (`archguard-desktop` & `archguard-desktop-ui`)

No new top-level tab is added to [app.slint](../../crates/svelo-desktop-ui/ui/app.slint):

1. **Start tab — Health history & builder ([start_kpis.slint](../../crates/svelo-desktop-ui/ui/start_kpis.slint), [start_ui/kpis.rs](../../crates/svelo-desktop/src/start_ui/kpis.rs)):**
   - `Glance::new` consumes retroactive `hist-*.json` snapshots automatically
     (filtered by active config scope), filling the health sparkline immediately
     after history is built.
   - Adds a **"Build history from Git"** button (with window/step preset and
     Cancel) that runs `sample_architecture_history_cancellable` on a worker
     thread tracked by [busy.rs](../../crates/svelo-desktop/src/busy.rs) and
     `self_trace::progress`, updating the sparkline and time-lapse timeline on
     completion or partial cancellation.
2. **Start tab (World View) & Graph view — Time-lapse slider:**
   - Hidden when fewer than 2 cached `HistoryFrame`s exist (zero clutter).
   - When ≥ 2 frames exist, shows a compact playback bar (Play/Pause, slider,
     date + short SHA + health + SCC badge, **"Return to Live"** button) that
     replays cached module graphs and cycle highlights with an explicit
     read-only banner (`Historical replay · static imports only`).
3. **Blame trigger on cycles:**
   - Cycle detail panels in Start / Graph expose a **"Find introducing commit"**
     action running `blame_finding` on a worker thread (`busy::Job`) and
     displaying the culprit commit, introducing edge evidence, confidence level,
     and any history gaps.

#### 6.3 MCP server (`archguard-mcp`)

Two new read-only tools in a dedicated `history_router()` (`history_tools.rs`),
enforcing F02 path policy (`tools::resolve_root`) and the 4-KiB response budget
(`tools::guarded` / `engineering_tools::page`):

- `architecture_history`: reads cached `.archguard/history/` points for the
  active config, or performs bounded read-only in-memory sampling (`max_points`
  default `12`, hard cap `24`) without writing to `.archguard/history/`.
- `blame_finding`: read-only bisect/blame (`max_probes` default `20`, hard cap
  `25`) returning culprit metadata, bounded introducing edges, confidence,
  oscillation/predecessor notes, and gaps.

### 7. Crate placement

All new engine modules (`history_git.rs`, `history_cache.rs`, `history.rs`,
`blame.rs`) live in `archguard-engine` (Layer 2, beside `snapshot.rs`,
`comparison.rs`, `staged.rs`, `git_cmd.rs`), reusing `archguard-core`,
`archguard-analysis`, `archguard-extract`, and `archguard-services`. No new
workspace crate, no change to [check_architecture.py](../../scripts/checks/check_architecture.py),
and no new `Cargo.lock` dependency are required.

## Alternatives

- **Use `git worktree add --detach` for historical checkouts.** Rejected:
  mutates `.git/worktrees/`, risks orphaned worktrees and index locks on
  interruption, invokes Git filter drivers unless neutralized, and cannot enforce
  size/symlink guards prior to disk writes. Extending `comparison.rs`'s
  `ls-tree` + `cat-file --batch` into a single reused tempdir is safer,
  self-cleaning, and faster via incremental blob diffs.
- **Run compiler helpers (`semantic_graph`) on historical commits.** Rejected as
  default: historical commits lack matching toolchains, build artifacts, and
  dependencies, making sampling orders of magnitude slower and producing
  inconsistent coverage swings across time. Static-only extraction with explicit
  `semantic_status = "unmeasured"` is fast, deterministic, and honest.
- **Store retroactive history in a separate directory or SQLite DB.** Rejected:
  splitting history from `.archguard/history/` would leave `archguard trend` and
  the Start tab's `ScoreHistory` empty until wired separately. Writing
  backward-compatible `Snapshot` JSONs to `.archguard/history/` and replay
  frames to `.archguard/history/frames/` unifies manual and retroactive trends
  while keeping `read_snapshots` fast and unaffected by frame data.
- **Add a dedicated `History` top-level tab in the Desktop UI.** Rejected: the
  view bar is already dense; embedding the health builder in `Start` and a
  conditional time-lapse bar in the World/Graph views keeps navigation compact
  and shows zero extra chrome when no history has been built.
- **Use `git bisect` subprocess directly.** Rejected: `git bisect` mutates
  `HEAD`, the working tree, and `.git/BISECT_*` state, cannot share ArchGuard's
  snapshot cache, and cannot continue safely when the working tree has
  uncommitted edits.

## Consequences

- Existing repositories that never run `archguard history` or `blame-finding`
  see zero UI clutter and byte-identical CLI, MCP, snapshot, and golden outputs.
- Teams onboarding an existing Git repository can backfill a 12-month health
  and cycle trend in seconds and pinpoint the exact commit behind a cycle, layer
  violation, or shared table without touching their working tree.
- Because historical sampling skips compiler helpers, cycles that exist *only*
  via compiler-resolved virtual calls or implicit supertypes (not static imports)
  will not appear in historical points or blame probes; every report marks
  `semantic_status = "unmeasured"` to prevent false certainty.
- Applying the current effective `archguard.toml` across historical commits
  ensures apples-to-apples zoom depth and layer rules, at the trade-off that
  historical commits whose directory layout predates current `source_roots` may
  yield fewer nodes (surfaced in `nodes` count and diagnostics).

## Open points

- Whether a future opt-in `--with-semantic` flag on `blame-finding` (bounded to
  small probe counts) should allow compiler-backed bisect for call-only cycles
  when the local build environment stays compatible across the range.
- Whether `archguard history` should support a `--gc` / retention policy to
  prune obsolete `.archguard/history/frames/` entries belonging to old
  `config_hash` values.
- Whether `archguard doc --arc42` Chapter 10 (Quality Requirements) should
  embed a compact history trend table when `.archguard/history/` contains
  sampled points.

## History

- **2026-12-08:** Proposed architectural design covering retroactive Git history
  sampling, unified `.archguard/history/` caching, architecture bisect, Desktop
  UI integration, and read-only MCP tools.
