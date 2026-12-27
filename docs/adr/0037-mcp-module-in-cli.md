# ADR 0037: Integrate `svelo-mcp` as the `mcp` module in `svelo-cli`

- **Status:** accepted
- **Date:** 2026-12-27

## Context

Svelo dogfoods its own architectural metrics (`svelo check .`) on its 26-crate Rust workspace.
With 0 cycles, 0 layer violations, and 0 tangledness, the workspace still reported **1 structural
Stable Dependencies Principle (SDP) violation** (`health.score = 99.2` instead of `100.0`):

- `svelo-mcp/src` had `fan_in = 1` (used exclusively by `svelo-cli/src`) and `fan_out = 1`
  (`svelo-engine/src`), giving instability `I = 1 / (1 + 1) = 0.50`.
- `svelo-engine/src` had `fan_in = 3` (`svelo-cli/src`, `svelo-mcp/src`, `svelo-desktop/src`) and
  `fan_out = 18` (all Layer 1 and Layer 2 domain crates), giving instability
  `I = 18 / (3 + 18) = 0.857`.
- Because `svelo-mcp/src` (`I = 0.50`) depended on the less stable `svelo-engine/src` (`I = 0.857`),
  `svelo-mcp/src -> svelo-engine/src` triggered an SDP violation (`0.50 < 0.857`).

Unlike `svelo-engine` (which has three callers) or the reusable Layer 0–2 libraries, `svelo-mcp`
was never published or consumed independently: it was a Layer 3 adapter library whose sole caller
was `svelo-cli/src/main.rs` (`svelo mcp`). Keeping it as a separate crate therefore created an
artificial intermediate stability node inside Layer 3 (`svelo-cli -> svelo-mcp -> svelo-engine`)
without a second consumer.

Svelo's own `validate_plan` simulation (merging `svelo-mcp/src` into `svelo-cli/src`) predicted:

- `sdp_violations`: `1 → 0`
- `health.score`: `99.2 → 100.0`
- `acd`: `5.808 → 5.160` (`-0.648`)
- `sccs`: `0` (unchanged), `introduced_total`: `0`

## Decision

Integrate `crates/svelo-mcp` directly into `crates/svelo-cli` as the `mcp` module tree
(`crates/svelo-cli/src/mcp.rs` and `crates/svelo-cli/src/mcp/*.rs`), removing `crates/svelo-mcp`
from the Cargo workspace:

1. **Single binary preserved:** `svelo` remains one binary shipping both CLI commands and
   `svelo mcp` without changes to release workflows, archive formats, or installation docs.
2. **Async confinement preserved:** `rmcp` and `tokio` move from `svelo-mcp/Cargo.toml` into
   `svelo-cli/Cargo.toml`, remaining confined to `crates/svelo-cli/src/mcp.rs` and its submodules;
   `svelo-engine` and all Layer 0–2 crates remain strictly synchronous.
3. **Module boundary enforced by Svelo:** `.svelo/svelo.toml` removes the `mcp` layer, removes
   `"mcp"` from `cli.may_depend_on`, and adds `[[dependency_rules]]` `cli-no-mcp-internals` so
   that CLI command and helper modules cannot import `svelo-cli/src/mcp.rs` or
   `svelo-cli/src/mcp/**` — only `svelo-cli/src/main.rs` dispatches `svelo mcp`.
4. **Zero file cycles (`deny_cycles = "file"`):** All moved MCP modules import sibling items via
   `crate::mcp::<module>::<symbol>` rather than through `mcp.rs` re-exports.

## Alternatives

- **Alternative A — Extract a separate `svelo-mcp` binary (`bin`):**
  Would eliminate the `svelo-cli -> svelo-mcp` incoming edge (`I(svelo-mcp) = 1.0`), resolving the
  SDP violation, but would require shipping, signing, documenting, and updating a second binary
  across all release platforms (`svelo-update`, GitHub release archives, Homebrew/MSI/AppImage,
  and agent MCP configurations currently pointing to `svelo mcp`). Rejected for unnecessary
  operational and packaging complexity.
- **Alternative B — Relax the SDP gate or add an allowlist exemption for `svelo-mcp`:**
  Rejected. Exempting our own Layer 3 wrapper would hide a real structural smell (`svelo-mcp` has
  only one caller) and contradict the dogfooding goal of `max_sdp_violations = 0` on Svelo itself.
- **Alternative C — Integrate `svelo-mcp` as `svelo-cli::mcp` (chosen):**
  Removes the single-caller intermediate crate, brings `sdp_violations` to `0` and `health.score`
  to `100.0`, preserves the single `svelo` binary and release pipeline, and enforces the internal
  CLI/MCP boundary via `[[dependency_rules]]` (`cli-no-mcp-internals`).

## Consequences

- Workspace crate count drops from `26` to `25` (`77 → 75` allowed workspace dependency edges in
  `scripts/checks/check_architecture.py`).
- `svelo check .` reports `0` SDP violations and `health.score = 100.0` (with `0` SCCs and `0`
  layer violations).
- `cargo test -p svelo-cli` now compiles and executes both CLI tests and all MCP server/tool unit
  tests in one crate; `scripts/checks/gate.sh` triggers `mcp-smoke` and `svelo-desktop` contract
  tests on `svelo-cli` changes.
- `crates/svelo-desktop/src/help_ui.rs` reads `../svelo-cli/src/mcp` to verify that every MCP
  prompt in the desktop help dialog matches an existing tool handler.

## History

- **2026-12-27:** Proposed and accepted as part of the `svelo-polish` effort (Ticket 09).
