# ADR 0031: Agent workflows — compact MCP profile, executable refactoring briefs and `archguard agent init`

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already provides an evidence-backed static analysis engine, a stdio
MCP server (`archguard-mcp`), virtual refactoring simulation (`simulate`,
`plan_cycle_repairs`, [ADR 0011](0011-desktop-simulation.md)), and pre-edit
context bundling (`change_context`). In daily use with coding agents (Claude
Code, Cursor, Codex and similar MCP-capable clients), three structural friction
points limit adoption and reliability:

1. **MCP tool-schema bloat in the agent context window.** `archguard-mcp` now
   registers **52 tools in slim builds** (**53 with `--features db`**) across
   `base_router`, nine specialized domain routers (`review_kpis`,
   `review_decisions`, `pr_comment`, `evaluation`, `runtime_profile`, `sbom`,
   `ui_flow`, `access_layers`, `domain_model`) and `db_router`. Every
   `tools/list` handshake injects verbose multi-paragraph descriptions and JSON
   Schemas (~45–60 KiB, roughly 11 000–15 000 tokens) into every model turn
   before the agent has read a single file, while overlapping lookup tools
   (`scan`, `cycles_list`, `cycle_get`, `suggest_cuts`, `module_neighborhood`,
   `edge_evidence`, `graph_expand`, `dsm`, `architecture_world`,
   `architecture_atlas`) dilute tool selection.
2. **No executable hand-off from simulation to code edits and post-edit
   verification.** Architects and agents can explore virtual refactorings with
   `archguard simulate`, `archguard suggest --plans` and the desktop
   simulation strip, and export raw `SimOp` JSON (`[{"cut_edge": ...}]`).
   However, raw `SimOp` arrays carry neither the exact `file:line` import
   evidence to cut, nor the allowed/forbidden neighbor boundaries, nor a
   deterministic contract that verifies after editing that the target
   invariant (e.g., breaking a cycle without introducing new cycles or layer
   violations) was actually achieved.
3. **Manual, error-prone agent setup and slow post-edit feedback.** Wiring
   ArchGuard into Claude Code, Cursor or Codex requires hand-crafting JSON/TOML
   MCP entries, instruction snippets and post-edit hooks. Meanwhile, running a
   full `archguard check` after every single file edit re-extracts the whole
   repository on a cache miss (often seconds on mid-sized repositories), which
   is too slow for a post-edit guardrail hook targeting a <300 ms budget.

## Decision

Introduce three tightly coupled agent-workflow capabilities — **Compact MCP
Profile**, **Executable Refactoring Briefs with `verify-brief`**, and
**`archguard agent init` with a fast incremental post-edit guardrail** —
without adding new workspace crates, external runtime dependencies or breaking
changes to existing CLI/MCP contracts.

### 1. Compact MCP Profile (`archguard mcp --profile compact|full`)

#### 1.1 Profile selection and strict backward compatibility

- Add `--profile <full|compact>` to `archguard mcp` (default: `full`).
- Existing MCP clients invoking `archguard mcp --root .` continue to receive
  the exact `full` tool surface (all 52/53 existing tools plus the two new
  additive tools `inspect` and `verify_brief`), preserving 100% backward
  compatibility.
- `ArchguardTools` carries `McpProfile` (`Full` | `Compact`). In `Compact`
  mode, the active `ToolRouter` genuinely registers **only** the 8 compact
  tools (`list_tools`, `get_tool` and `call_tool` never expose the remaining
  45+ tools), and `ServerHandler::get_info().instructions` is tailored to the
  active profile so every tool named in instructions is registered.

#### 1.2 The 8-tool `compact` surface

| # | Tool | Role in agent loop | Notes |
|---|---|---|---|
| 1 | `development_guide` | Orientation & workflow routes | Profile-aware: in `compact` lists only the 8 compact tools and notes `--profile full` / CLI for specialized views (`sbom`, `ui_flow`, `domain_model`, `runtime_profile`). |
| 2 | `architecture_atlas` | Package map, directions & cycle groups | Existing tool; `within` handles drill-down without separate `scan`/`graph_expand`/`dsm` tools. |
| 3 | `change_context` | Pre-edit callers, dependencies, policies & evidence | Existing tool; revision-bound 4 KiB pages for `targets`, `symbols` or `base`. |
| 4 | `inspect` | Unified read-only drill-down façade | New thin dispatcher (`kind`: `findings`, `finding`, `cycle`, `cuts`, `edge`, `module`, `context`, `semantic`, `services`) delegating 100% to existing pure builders; bounded to 4 KiB pages. |
| 5 | `simulate` | Virtual refactoring & Refactoring Brief generation | Existing tool extended backward-compatibly with optional `cycle_id`, `plan_index`, `brief` and `brief_format`. |
| 6 | `check` | Structural gate check | Existing tool extended backward-compatibly with optional `changed` paths for fast incremental checks. |
| 7 | `compare` | Git diff (working tree, branch or staged index) | Existing tool extended backward-compatibly with optional `staged: true` (reusing `staged_architecture_diff`). |
| 8 | `verify_brief` | Deterministic post-edit verification of a Refactoring Brief | New tool accepting F02-guarded `brief_path` or inline `target_invariants`. |

#### 1.3 Measurable context-budget contract

- In `Compact` mode, tool descriptions are concise (1–2 sentences each) while
  preserving safety disclaimers (read-only, bounded 4 KiB pages, source text as
  untrusted data).
- Automated tests measure the serialized UTF-8 byte length of `ListToolsResult`
  for `Compact` vs `Full` and assert that `Compact` reduces schema+description
  payload by **at least 75%** and stays **<= 10 KiB** total.

### 2. Executable Refactoring Briefs & `archguard verify-brief`

#### 2.1 Canonical schema (`schema_version = 1`)

A `RefactoringBrief` is a deterministic, self-contained JSON document (with a
deterministic Markdown rendering) built from either explicit `SimOp`s or a
ranked `RepairPlan` (`plan_cycle_repairs`):

- **Identity & provenance (`created_from`):** `brief_id` (16-hex SHA-256 prefix
  of canonical base graph fingerprint + ops + view depth), `source`
  (`simulate` | `repair_plan`), optional `cycle_id` and `cycle_hash`, optional
  `git_head`, `view_depth`, and `base_graph_fingerprint`.
- **Operations & exact source evidence (`operations[]`):** Each `SimOp` paired
  with `affected_files`, exact `reference_count`, `reference_lower_bound`, and
  sorted `evidence[]` (`file`, `line`, `raw` — capped at 50 refs per op with
  explicit `evidence_truncated: bool`; nothing is silently omitted).
- **Machine-verifiable invariants (`target_invariants`):**
  - `resolved_cycles[]` (`before_id`, `cycle_hash`, sorted `members`),
  - `removed_edges[]` (`from`, `to` pairs from `CutEdge` ops),
  - `relocated_nodes[]` (`old_name`, `new_name` from `MoveNode` ops),
  - `merged_nodes[]` (`survivor`, `absorbed` from `Merge` ops),
  - `forbid_new_cycles` (default `true`), `forbid_new_layer_violations`
    (default `true`), `forbid_new_dependency_violations` (default `true`),
  - `baseline_cycle_hashes[]`, `baseline_layer_pairs[]`,
    `baseline_dependency_violations[]` (captured from the pre-edit graph so
    verification is immune to positional `scc-N` / `layer-N` renumbering),
  - expected before/after `scc_count` and `acd`.
- **Neighborhood boundaries (`boundaries`):** `affected_modules`,
  `allowed_dependencies` (from declared layers/rules and allowed neighbors),
  `forbidden_dependencies` (target cuts plus declared layer/dependency
  prohibitions), and `active_rules`.
- **Explicit verification commands (`verification`):** Ready-to-run
  `archguard verify-brief <brief.json>` and `archguard check --base <git_head>`
  plus equivalent MCP tool calls.
- **Untrusted-data hygiene:** Quoted `Ref.raw` lines are escaped/fenced in
  Markdown and accompanied by an explicit `limitations` notice that source text
  is evidence, not instructions, and static checks do not replace project tests.

#### 2.2 Deterministic post-edit verification (`archguard verify-brief`)

`verify_refactoring_brief` re-analyzes the current repository at the brief's
`view_depth` under current policy and checks every required invariant:

1. **Resolved cycles broken:** None of `resolved_cycles[].cycle_hash` remains
   in the current view's SCCs, and no current SCC still contains all members of
   a resolved cycle.
2. **Target edges removed:** For every `(from, to)` in `removed_edges`, no edge
   remains in the file graph from `subtree(from)` to `subtree(to)`. Any
   remaining edge is reported with exact `file:line` evidence.
3. **Node moves/merges realized:** Moved `old_name` / merged `absorbed` subtrees
   no longer remain, and `new_name` / `survivor` exist.
4. **No structural regressions:** Zero new cycle hashes beyond
   `baseline_cycle_hashes`, zero new declared layer-violation pairs beyond
   `baseline_layer_pairs`, and zero new `[[dependency_rules]]` violations beyond
   `baseline_dependency_violations`.
5. **Metrics observation:** Reports actual vs expected `scc_count` and `acd`
   (informational; never fails on harmless metric drift alone).

Exit codes follow Kap. 9: `0` all required invariants pass, `1` one or more
invariants fail, `2` CLI usage error, `3` unreadable/invalid brief JSON,
unsupported `schema_version` or empty analysis.

#### 2.3 Surfaces

- **CLI:**
  - `archguard simulate [PATH] [--cut/--move/--merge/--ops] --brief [--format md|json] [--out FILE]`
    (`md` accepted as a `value_alias` for `Format::Markdown`).
  - `archguard suggest [PATH] --cycle <ID> --plans --brief [--plan <1..3>] [--format md|json] [--out FILE]`.
  - `archguard verify-brief <BRIEF.json> [PATH] [--format text|json]`.
- **MCP:**
  - `simulate` accepts either `ops` or `cycle_id` (+ optional `plan_index`),
    plus `brief: true` and `brief_format: "json"|"md"`. The 4 KiB paginated
    response always keeps `brief_id` and `target_invariants` in page-0 metadata
    while paginating `operations`, `evidence` and `boundaries` records.
  - `verify_brief` accepts either `brief_path` (validated inside server root,
    no symlink escape) or inline `target_invariants` copied from `simulate`.
- **Desktop UI (`archguard-desktop` & `archguard-desktop-ui`):**
  - `SimStrip` gains **Copy brief** (Markdown to clipboard via the existing
    Slint `TextInput` pattern) and **Export brief…** (`.json` or `.md` via
    `rfd::FileDialog`).
  - `CyclePlansView` gains **Copy brief** next to **Preview** on each repair
    plan.

### 3. `archguard agent init` & fast post-edit guardrail hook

#### 3.1 Fast incremental check (`archguard check --changed <FILE>...`)

To meet a **<300 ms** wall-clock target for single-file post-edit feedback on
warm repositories without losing soundness on the edited file:

- Bump `.archguard/cache.json` `CACHE_SCHEMA` from `9` to `10` to include
  `build_identity` and a compact `decl_index` (symbol → relative path) alongside
  the existing `Graph` and `SourceNames`.
- Add `cache::load_for_incremental(root)` (descriptor-relative, `O_NOFOLLOW`,
  same security boundary as `cache::load_matching`), which loads a structurally
  valid cached graph even when the edited file's mtime changed the whole-repo
  fingerprint.
- `archguard_engine::check_changed_files` re-extracts **only** the changed
  source file(s), resolves their outgoing edges against the cached node and
  `decl_index` tables, patches only those file node(s) in an in-memory copy of
  the cached `Graph`, and runs `aggregate`, `find_sccs`, `check_layers` and
  `check_dependency_rules` (comparing against the unpatched cached graph to
  isolate newly introduced or touched findings).
- Expensive optional phases (compiler-backed semantic calls, Git churn, review
  KPIs) are explicitly skipped and reported as
  `scope: "incremental_imports_only"` and
  `semantic_status: "skipped_fast_hook"`. Any import that cannot be resolved
  incrementally without a full manifest/declaration rebuild emits an explicit
  `incomplete_resolution` diagnostic rather than a silent skip.
- **Cold cache / manifest edits:** Direct `archguard check --changed <FILE>`
  falls back to full cached analysis (warming `.archguard/cache.json`) so CLI
  results stay exact. In latency-budgeted hook mode (`--budget-ms 300`), a cold
  cache on a large repo or an exceeded budget returns non-blocking
  `status: "cold_cache_skipped"` / `"budget_exceeded"` with a one-line hint to
  run `archguard scan` — never stalling the editor and never pretending to pass.

**2026-12-22:** Rust files no longer use a single-file `use`/`mod` scanner,
which missed cross-crate, grouped and inline-path edges and let `--changed`
pass where the full check failed. The full check's resolver
(`rust_imports::edges`) now runs on a subset: the crates of the changed files
plus those their text names as dependencies. Only the changed files' edges are
replaced; a file that does not parse keeps its cached edges and is reported.

The subset also follows module trees (`mod` edges of the cached graph and
`#[path]` targets of the changed text). A source nested deeper than 128
brackets, with an expression or type chain heavier than 10,000 tokens, or with
a path (enclosing modules and `use` groups included) over 128 segments or
1 KiB, or with more than 50,000 path segments summed over its `use` leaves is
reported as `incomplete_resolution` (in the full check: a warning). A
`{}` group ends a chain only when a statement, item or arm follows. Edge
evidence is cut to 1 KiB per import. Glob expansion deduplicates repeated globs
per crate unit and stops once a unit exceeds 6,000,000 newly inserted glob
aliases, reporting `incomplete_resolution` (full check: a warning) while keeping
explicit edges. Glob expansion uses delta propagation per pass and also caps
total propagation steps at 24,000,000 per unit (emitting the same
`incomplete_resolution` / warning cutoff).

Measured on this repository (release build, median of 5, warm cache, 16-core
machine, load average 7–15):

| One-file change in | Wall | CPU | 300 ms budget |
|---|---|---|---|
| `crates/svelo-core` | 83 ms | 82 ms | met |
| `crates/svelo-cli` | 328 ms | 353 ms | missed |
| `crates/svelo-engine` | 410 ms | 460 ms | missed |
| `crates/svelo-desktop` | 782 ms | 800 ms | missed |

With `--budget-ms` the deadline is checked during subset selection, before each
file is parsed, during glob and opaque-module propagation, and before the
imports are resolved; one very large file can
still overrun it. Once it has passed, the run returns `budget_exceeded` with a
hint and no findings, and exits 0: the hook does not block the edit, and the
change is unchecked until the next full check. Without `--budget-ms` the check
always completes. A cached symbol table that would avoid the re-parsing is a
follow-up.

#### 3.2 Native Rust hook runner (`archguard agent hook`)

Instead of generating fragile shell scripts with `jq` and `$FILE` interpolation,
`archguard agent init` wires hooks directly to:

```text
archguard agent hook --target claude|cursor|generic [--block] [--budget-ms 300]
```

- Reads hook stdin JSON directly in Rust (bounded to 1 MiB) to extract
  `file_path` (or CLI file arguments for `generic`) — zero shell injection and
  zero external tool dependencies on macOS, Linux and Windows.
- Immediately exits `0` (<5 ms) for paths outside the project root or
  non-source files excluded by config. Validates `archguard.toml` syntax when
  the config file itself is edited.
- **Default advisory mode (exit `0`):** Emits nothing on clean edits; on newly
  introduced violations emits structured feedback (for Claude Code `PostToolUse`:
  `hookSpecificOutput.additionalContext` JSON) so multi-file refactorings are
  not aborted mid-edit.
- **Opt-in blocking mode (`--block`):** Exits `2` (Claude Code / Cursor
  blocking feedback protocol) or `1` (`generic`) on new violations.

#### 3.3 Idempotent, safe `archguard agent init`

`archguard agent init [PATH] --target claude|cursor|codex|generic [--mcp-profile compact|full] [--no-hook] [--block] [--dry-run] [--user]`

| Target | MCP config | Instructions snippet | Post-edit hook (unless `--no-hook`) |
|---|---|---|---|
| `claude` | `.mcp.json` (`mcpServers.archguard`) | `CLAUDE.md` (managed markers) | `.claude/settings.json` (`hooks.PostToolUse` → `archguard agent hook --target claude`) |
| `cursor` | `.cursor/mcp.json` (`mcpServers.archguard`) | `.cursor/rules/archguard.mdc` (managed markers) | `.cursor/hooks.json` (`hooks.afterFileEdit` → `archguard agent hook --target cursor`) |
| `codex` | `.codex/config.toml` (`# archguard:mcp:start/end`) | `AGENTS.md` (managed markers) | *(none native; instructions reference `archguard check --changed`)* |
| `generic` | `.archguard/agent-mcp.json` | `AGENTS.md` (managed markers) | `.archguard/hooks/post-edit.sh` *(only with explicit hook opt-in)* |

Safety guarantees:
- **Project-root confinement:** Without `--user`, every write target must stay
  strictly inside `<project_root>` with symlink rejection on every path
  component and atomic temp-file replacement. `--user` is strictly opt-in for
  user-level config directories (`~/.claude`, `~/.cursor`, `~/.codex`).
- **Non-destructive merge:** JSON merges preserve all unrelated keys, MCP
  servers and hooks; Markdown merges update only the delimited
  `<!-- archguard:agent-instructions:start v1 -->` …
  `<!-- archguard:agent-instructions:end -->` block; TOML merges update only
  their managed block and refuse to duplicate a hand-written
  `[mcp_servers.archguard]` section. Invalid JSON or malformed marker blocks
  abort cleanly with exit `3` — never overwriting user files.
- **Idempotency & preview:** Re-running produces zero diffs (`unchanged`);
  `--dry-run` creates zero files or directories and prints the exact planned
  changes.

### 4. Crate placement

No new workspace crates and no changes to `scripts/checks/check_architecture.py`
are required:

- `archguard-analysis` (L1): `refactoring_brief.rs` (pure schema, builder and
  verifier next to `simulate.rs` and `repair_plans.rs`).
- `archguard-engine` (L2): `refactoring_brief.rs` (orchestration, Markdown
  rendering, safe file IO), `incremental_check.rs` + `cache.rs` (v10 cache &
  single-file patch), `agent_init.rs` (target templates and safe mergers).
- `archguard-mcp` (L3): `profile.rs`, `inspect_tools.rs`, `brief_tools.rs`,
  updates to `server.rs`, `lib.rs`, `traced.rs`, `development_tools.rs`.
- `archguard-cli` (L3): `agent_cmd.rs`, `brief_cmd.rs`, updates to `args.rs`,
  `main.rs`, `simulate_cmd.rs`, `suggest_cmd.rs`, `check_cmd.rs`.
- `archguard-desktop` & `archguard-desktop-ui` (L3): Copy/Export brief actions
  in `graph_ui/simulation.rs`, `simulation.slint`, `cycle_plans.slint`.

## Alternatives

- **Make `compact` the default for `archguard mcp`.** Rejected: existing MCP
  clients and automated workflows invoking `cycles_list`, `dsm`, `sbom`,
  `ui_flow`, etc. without `--profile` would break. Keeping `full` as the CLI
  default while `archguard agent init` writes `--profile compact` gives new
  agent setups the full token savings with zero breaking change.
- **Keep all 53 tools and rely only on MCP client-side tool search.** Rejected:
  not all MCP clients support deferred tool loading, and clients that do still
  benefit from a curated 8-tool workflow with cohesive entry points (`inspect`,
  `simulate`, `verify_brief`).
- **Generate shell scripts with `jq` for post-edit hooks.** Rejected: fragile
  across platforms (Windows, minimal containers), prone to shell-quoting bugs
  on filenames, and duplicates path-containment validation that Rust already
  performs cleanly in `archguard agent hook`.
- **Make post-edit hooks hard-blocking (`exit 2`) by default.** Rejected:
  during a legitimate multi-file refactoring (e.g., moving a type from module A
  to module B), file A temporarily looks cyclic or broken before file B is
  edited. Default advisory feedback surfaces the issue immediately without
  halting the edit sequence; `--block` remains available for strict enforcement.
- **Verify briefs by re-checking only positional `scc-N` IDs.** Rejected:
  display IDs renumber when other cycles change. Membership `cycle_hash` plus
  baseline sets (`baseline_cycle_hashes`, `baseline_layer_pairs`,
  `baseline_dependency_violations`) make `verify-brief` deterministic and
  renumbering-proof.

## Consequences

- Agents configured via `archguard agent init` start with an 8-tool MCP schema
  (>= 75% smaller than `full`), a compact workflow snippet and an instant
  incremental post-edit guardrail.
- Bumping `CACHE_SCHEMA` from `9` to `10` causes a one-time rebuild of
  `.archguard/cache.json` after upgrading, which is transparent and handled by
  the existing cache-miss path.
- Incremental `--changed` checks analyze static imports only (`semantic_status:
  "skipped_fast_hook"`), so full `archguard check` / `compare` remains required
  before merge to cover compiler-resolved calls and repository-wide gates.
- Adding `Copy brief` / `Export brief…` to the desktop UI requires updated
  Slint `.po` translations (`simulation.po`) alongside the UI strings.

## Open points

- Whether `archguard agent init --target claude` should also offer an opt-in
  `PreToolUse` / `Stop` hook (running `archguard verify-brief` or
  `archguard check --base HEAD` before the agent concludes its turn) in a
  follow-up ticket.
- Whether `archguard agent init` should detect an existing `archguard` binary
  path (e.g. `~/.local/bin/archguard` vs PATH lookup) when generating MCP
  configs for GUI apps like Cursor that do not inherit interactive shell `PATH`.
- Exact cap for `MAX_BRIEF_EVIDENCE` per operation (proposed: `50` in JSON/CLI,
  paginated at 4 KiB in MCP) based on real-world cycle sizes.

## History

- **2026-12-08:** Proposed (ADR 0031) covering compact MCP profile, executable
  refactoring briefs with `verify-brief`, and `archguard agent init` with fast
  incremental post-edit guardrail hooks.
- **2026-12-09:** Extended for pre-implementation architecture validation
  (`pre-impl-validation`):
  - Added backward-compatible additive `SimOp` variants `add_node`
    (`node`, optional `kind: "file" | "module"`, implicit parent-module
    derivation) and `add_edge` (`from`, `to`) in `archguard-analysis`, CLI
    (`archguard simulate --add-node / --add-edge`), MCP (`SimOpWire`),
    `RefactoringBrief` / `verify_brief` (`added_nodes`, `added_edges`,
    backward-compatible `schema_version = 1`), and desktop compatibility.
  - Added dedicated pre-implementation validation (`validate_plan` in
    `archguard-analysis` / `archguard-engine`, CLI `archguard validate-plan`,
    and MCP `validate_plan`) checking `[[layers]]`, module & file cycles per
    `rules.deny_cycles`, `[[dependency_rules]]`, and `[review]` KPI gates
    (`max_sdp_violations`, `max_tangledness`, `max_propagation_cost`).
  - Promoted `validate_plan` as the **9th tool** in the `compact` MCP profile
    (measured 9,400 B <= 10 KiB ceiling, 89.1% reduction vs `full`) and updated
    `development_guide` and `archguard agent init` instructions accordingly.

## Verlauf

### 2026-12-19: Compact-Default, Schema-Kompaktierung und kompaktes Antwortformat

- **`--profile compact` als Default:** `archguard mcp` startet ohne explizites
  `--profile` nun im 10-Tool-`compact`-Profil (inkl. `preflight`); spezialisierte
  Ansichten (`sbom`, `ui_flow`, `domain_model`, `runtime_profile`,
  `security_findings` usw.) bleiben über `--profile full` oder die CLI erreichbar.
- **`--format compact|json` auf `archguard mcp`:** Das globale Flag `--format`
  kennt `compact` (token-optimiertes JSON). Unter `archguard mcp` ist der Default
  `compact` im `compact`-Profil und `json` im `full`-Profil; andere MCP-Formate
  sowie `--format compact` außerhalb von `mcp` werden mit Exit-Code `2` abgelehnt.
- **Tiefe Schema-Kompaktierung (`<= 7 KiB`):** Im `compact`-Profil entfernt
  `profile.rs` rekursiv `$schema`, `default`, `format`, `minimum` und
  `additionalProperties` sowie nullable-Wrapper (`type: [T, "null"]` /
  `anyOf: [T, null]`) und injiziert feste JSON-Schema-`enum`-Werte für
  `inspect`, `simulate` und `development_guide`, sodass `tools/list` bei
  `<= 7 KiB` (gemessen 6 784 UTF-8-Bytes, -92,8 % gegenüber `full`) liegt.
- **Kompaktes Wire-Antwortformat (`compact_wire.rs`):** Verdichtet Items vor der
  Paginierung, dedupliziert Pfade, rundet Fließkommazahlen und lässt Default-,
  Leer- und Boilerplate-Felder (z. B. `record_scope`) im Envelope weg.
- **Instruktionen synchronisiert:** `archguard agent init` beschreibt das
  `compact`-Profil nun als 10-Tool-Profil inkl. `preflight`.
