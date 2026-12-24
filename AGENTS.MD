- Split work into small tasks. A task is small enough when one agent can finish
  it with its own tests in one pass. Do reads and small edits yourself. Use a
  subagent only for a task that shares no files with other running work.
- Every file has one owner at a time. Before you edit, run `git status`. If a file
  you need has changes you did not make, do not edit it. Ask the user or the
  owning session. Tasks that touch the same file run one after another.
- Agents that edit in parallel each work in their own git worktree: start a
  session with `claude -w <name>`, or give a subagent worktree isolation. A new
  worktree starts from the last commit and does not contain uncommitted changes.
  If your task depends on them, stop and tell the user. Return your branch name
  when you finish. Do not merge into main unless the user asks.
- Clean up right after a merge; worktrees with commits are never removed
  automatically. Whoever merges a branch checks that the branch is contained in
  its target (`git merge-base --is-ancestor <branch> <target>`) and that the
  worktree has no uncommitted changes. Then they run `git worktree remove
  <path>`, delete the branch and its `worktree-agent-*` branch, and run `git
  worktree prune`. Leave worktrees of running agents and of other sessions alone.
- Track parallel work in `$(git rev-parse --git-common-dir)/agent-tasks.md`, which
  all worktrees share and git never commits. Before you start, add one line:
  task, owner, files. Remove it when you finish. Do not take a file another line
  already lists.
- Message another session only to resolve a conflict over a file, not for status
  updates. Every message costs that session a model round.

## Agent loop

Larger requests run through the global agent loop: skill `agent-loop`, model in
`~/.claude/skills/agent-loop/BLUEPRINT.md`. Specs and tickets live in `.scratch/<effort>/`
(local, excluded via `.git/info/exclude`, see `docs/agents/issue-tracker.md`). A global hook
blocks `git merge` of commits without an Opus review approval.

- Base branch: `main`. Integration branch: `integ/<effort>`; merging it into `main` needs the user.
- security-paths: `crates/svelo-update/**`, `crates/svelo-mcp/**`, `crates/svelo-extract/**`, `crates/svelo-flow-*/**`, `crates/svelo-report/**`, `crates/svelo-engine/**`, `scripts/**`
- ui-paths: `crates/svelo-desktop/**`, `crates/svelo-desktop-ui/**`
- ui-check: `SVELO_DESKTOP_SNAPSHOT=/tmp/svelo-ui-check.png cargo run -p svelo-desktop --features snapshot --locked -- .`
- release-gate: `scripts/checks/gate.sh full`
- mutation: `sh -c 'd=$(mktemp); o=$(mktemp -d); trap "rm -rf $d $o" EXIT; git diff main...HEAD > "$d" && n=$(cargo mutants --in-diff "$d" --list -- --locked | wc -l | tr -d " "); if [ "$n" -gt 150 ]; then echo "mutation=skipped ($n mutants > 150 cap)"; exit 0; fi; cargo mutants --in-diff "$d" -o "$o" -j 4 --timeout 300 -- --locked'`
- The gate is `scripts/checks/gate.sh`, run in the ticket worktree. It prints `<step>=<exit code>` per step
  and exits non-zero when one failed; quote those lines in the report and do not retype its commands.
  It waits for one of two slots and a calm machine itself (16 cores, 48 GB; user decision 2026-11-27).
  - `scripts/checks/gate.sh crate integ/<effort>`: crate gate for the ticket review. Crates = those the diff
    touches plus every workspace crate that depends on them; each failure is a finding with category `gate`
    (user decision 2026-11-27, speed). Fixtures-only diffs: name the crates whose tests read them as extra arguments.
  - `scripts/checks/gate.sh full`: the workspace as CI checks it (`--all-features`, audit, licenses). Runs once on
    the release candidate before every merge into `main` (and whenever the crate list would be the whole workspace).
  - Inner loop while working on one reader: `cargo test -p svelo-flow-<family>` (`common`, `clike`,
    `backend`, `jvm`, `dotnet`, `python`, `web`, `node`, `server`, `rust`).
  - `check_architecture.py` is a gate step: a new crate needs its `ALLOWED` entry and ARCHITECTURE.md §3.2,
    otherwise CI fails while all tests pass.
  - `mcp-smoke` is a gate step: runs the 6 toolchain-free CLI/MCP integration scripts (`smoke_cli.py`,
    `test_change_context.py`, `test_architecture_findings.py`, `test_development_mcp.py`,
    `test_staged_mcp.py`, `test_branch_mcp.py`) automatically in `gate.sh full` (with `--db`) and in
    `gate.sh crate` whenever `svelo-cli`, `svelo-mcp` or `scripts/integration/` change.
  - `scripts/hooks/pre-push` guards every push to `main` via `scripts/checks/gate.sh` (including
    direct chat pushes outside the agent loop); never bypass with `--no-verify` unless the user asks.
- After each block of merges into `integ/<effort>`, run `cargo test --workspace --locked --no-run`,
  `python3 -m unittest discover -s scripts/checks -p 'test_*.py'` and `python3 scripts/checks/check_architecture.py`
  on integ once (es-classdiagram 23/24: the allowlist test was red on the base and cost two reviews):
  tickets are reviewed on their own base, not in combination (es-indices: ticket 40 predated 36 and broke the
  desktop test build on integ). The merge hook gates only `integ/*` and `main`; stacked ticket branches may merge
  reviewed bases.
  Build agents run crate-local checks (fmt, `clippy -p`, `test -p`); when touching shared crates
  (`svelo-core`, `svelo-analysis`, `svelo-engine`), also run `scripts/checks/gate.sh rdeps-lib integ/<effort>`.
- A review finding blocks only for a regression against the base, a panic, security (including input-driven
  stalls) or an unmet acceptance item. A new form the reader does not read yet goes as one line into the
  effort's follow-up ticket, not into the findings (user decision 2026-11-27, 26/28 ran 11-12 rounds).
- Review also checks: no weakened or skipped tests, no new svelo findings against `main`.
- Reader tickets: the review also runs the spec's `## Abnahme-Probe` command and probes the
  real-code forms listed there (es-indices: qualified constants with equal names, factory
  methods, aliases on non-literal index names, request objects held in variables).
- Readers: every input that is not read yields a gap/diagnostic, never a silent skip.
- Heuristics match the name position of the API, not a receiver name or any key with the
  right name; each heuristic has a test with a lookalike that must not match.
- Reader fixtures include the house formatter's form of every pattern (google-java-format /
  IntelliJ wrap after `=`, prettier, black, Symfony base + `when@env`, trailing comments on
  key lines). Evidence lines come from the declaring key inside its own root, never from the
  first matching line in the file; one test per reader asserts a wrapped declaration's line.
- No per-match scan of the rest of the file (string masks, line counts from offset 0,
  `match_indices` per reference): build per-file tables once; lexers keep char, comment and
  text-block state across lines.
  In tree/group scanners (e.g. `pub use <L>::{self,self,...}`), deduplicate repeated parent slices
  in O(1) before cloning or inserting into sets so repeated references cannot trigger O(N²) work (dogfood-fixes 05);
  in mergers, evaluators, and renderers over untrusted items, keep a persistent `HashSet`/`BTreeSet` per key
  instead of re-cloning sets per input (avoiding O(F²·G) stalls) and cap per-entity/rendered collections
  (`MAX_*` + exact count/overflow notice) to bound O(G·F) memory/output amplification (v05-workflow-suite 06/07).
  Never call filesystem syscalls (`canonicalize`, `metadata`) or hash every path prefix inside an inner loop,
  never use a token-skip mode on unbalanced tokens (`<`) that bypasses length/depth caps, and check `deadline`
  before every parse/propagation/scan pass (review-findings 03/04/06).
  Every `security-paths` ticket proves linear scaling on all varying input axes (2-axis `N×M` product and single
  path/string length `L` via `svelo_test_support::test_clock::fastest_pair`) in Commit 1.
- Build rules (every build brief points here):
  - Intake `Files:`-Kopplung (maschinell per `rg` prüfen, übernommen aus globalem `SKILL.md` §5):
    (a) neue Felder an Structs → `rg -l '<Struct> \{' crates` (Literale in Test-Helpern);
    (b) neuer Reader → Registrierungsdatei (`services.rs`);
    (c) Akzeptanz nennt ADR/Übersetzung → `docs/adr/…`, `lang/de/*.po`, `texts.slint`;
    (d) Findings-Akzeptanz → `*_findings.rs`;
    (e) Produktiv- oder Testdatei mit ≥15 Funktionen (Decke 20, `scripts/hooks/compact_metrics.py`) → Geschwisterdatei `<stem>_<teil>.rs` **und** `src/lib.rs` (`mod`-Zeile) mit aufnehmen;
    (f) neuer Integrationstest in Crate mit `rg -l 'autotests = false' crates/` → `tests/all.rs` (neuer MCP-Router → `crates/svelo-mcp/src/traced.rs`);
    (g) Ticket löst temporären Fehler/Stub eines Vorgänger-Tickets ab → `rg -l '<Fehlertext|Symbol>' crates/` für nachgelagerte Stub-Tests;
    (h) neues CLI-Subcommand oder MCP-Tool → `crates/svelo-desktop-ui/ui/help_dialog.slint` und `crates/svelo-desktop-ui/lang/de/help.po` in `Files:`; dokumentiert ein Ticket einen CLI-/MCP-Tab-Eintrag aus einem anderen Ticket, steht dieses in `Blocked by:` (`help_ui.rs` gleicht beide Seiten strikt ab); bei MCP-Schema-/Parameter-Änderungen zusätzlich `rg -l '<tool_name>' crates/svelo-mcp/src/` prüfen und `development_tools.rs` bei Treffer aufnehmen;
    (i) neues Feld an einem `#[serde(deny_unknown_fields)]`-Config-Struct (`rg -l 'deny_unknown_fields' crates/svelo-core/src/`) → `crates/svelo-desktop/src/config_editor/catalogue.rs` in `Files:` aufnehmen und im Intake klären, ob `#[cfg(test)] FILE_ONLY` oder volle Settings-UI (`FIELDS` + `texts.slint` + `settings_view.po`) umgesetzt wird;
    (j) neues Feld an einem bestehenden Output-/Core-Struct in anderem Crate (z. B. `ArchitectureContext`) → per `rg -l 'pub struct <Name>' crates/` die Definitionsdatei in `Files:` aufnehmen.
  - Files allowed beyond the ticket's `Files:` line, each with a line
    `- [agent rN] Files+ <path>: <reason>` in the ticket: a struct literal broken by a new
    field, one registration call in `services.rs` or `traced.rs`, one `mod <test>;` line in
    `tests/all.rs` (`autotests = false`), a new sibling file in the same directory forced by
    the compactness hook. Anything else: stop with status "blocked".
  - Commit 1 "test: ..." contains only tests/fixtures and fails; put the red assertion line in
    its body. Commit 2+ contains the code.
  - When extending an existing op enum, rule set, or graph transform, Commit 1 includes at least
    one composition test combining the new variant/rule with existing state-mutating variants
    and cyclic/nested cases (pre-impl-validation 01: Merge+AddNode, AddNode+MoveNode; deep-analysis 06/09).
  - Fast/partial analysis paths (`check --changed`, `preflight`, `validate-plan`, `verify-brief`)
    that project `full check` must prove parity in Commit 1 against the shared multi-language
    matrix (`lang_parity_matrix.rs`, incl. `<pkg>/*`, `#[path]`, `modules.depth = 0`) or the
    seeded differential property test (`plan_validation_prop_tests.rs`).
  - Before writing code, read the ceilings in `scripts/hooks/compact_metrics.py` (method <=60
    lines, cyclomatic <=15, cognitive <=20, nesting <=4, <=6 parameters, <=20 functions per
    module); commit the first small step early so the hook reports before the design is set.
  - Each ticket adds fixtures in its own subdirectory; tests over a shared fixture root assert
    only on their own files, never `report.complete` or `gaps == 0` for the whole root.
  - Cargo in the foreground only, one cargo process per worktree at a time; never
    `run_in_background` for cargo.
  - Performance tests compare two input sizes (ratio, minimum of 3 runs) on CPU time via
    `crates/svelo-test-support/src/test_clock.rs` (`fastest_pair`), never wall clock or an absolute bound;
    the small run takes at least 20 ms CPU (27: wall-clock ratios went red under parallel gates). Note:
    `test_clock` measures calling-thread CPU only — measure worker-thread code inside the worker.

## Context before code

Use the svelo MCP server before reading or grepping widely; it answers structure from
the graph in bounded pages. The server's own instructions name the tools.

- Before the first edit: `change_context` with the files or symbols you will touch, and `validate_plan` for planned new files/modules/dependencies (if the MCP server is older and lacks `validate_plan`, fall back to `SVELO_TRUST_PROJECT_COMPILER=1 ./target/debug/svelo validate-plan .`).
- Grep for text the graph cannot answer, not to find callers or dependencies.
- After editing: the gate commands, then `check` and `compare` against your base branch.
