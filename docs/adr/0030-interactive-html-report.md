# ADR 0030: Interactive self-contained HTML report (`archguard report --format html`)

- **Status:** proposed
- **Date:** 2026-12-08

## Context

ArchGuard already provides a single-file shareable Markdown report via
`archguard report` and the desktop menu `File → Export → Report…`
([`crates/archguard-engine/src/share_report.rs`](../../crates/svelo-engine/src/share_report.rs),
[`crates/archguard-report/src/share_report.rs`](../../crates/svelo-report/src/share_report.rs)).
That Markdown export works well inside GitHub/GitLab viewers that render Mermaid
code blocks, with ASCII fallbacks from `archguard_report::ascii`.

However, teams reviewing architectures across organizational boundaries —
management, external auditors, developers inspecting a failed CI run without
installing ArchGuard Desktop, or stakeholders opening an emailed report offline
— hit four limitations of the static Markdown report:

1. **No interactivity.** Readers cannot filter findings, isolate a single cyclic
   SCC, inspect `file:line` source evidence behind a dependency edge, hover a
   Dependency Structure Matrix (DSM) cell, or focus a single service and its
   shared tables.
2. **Viewer dependency for diagrams.** Mermaid blocks fail to render in local
   Markdown previews, Confluence imports without plugins, email attachments, or
   air-gapped environments, falling back to plain-text ASCII drawings.
3. **Hard to navigate on large repositories.** Dumping full findings, cycles,
   DSM matrices, and service topologies linearly into static Markdown becomes
   unreadable on multi-hundred-module repositories (such as Apache Kafka with
   > 3 000 source files).
4. **No CI artifact viewer.** `action.yml` currently publishes SARIF for code
   scanning and a sticky PR comment, but offers no single-file visual artifact
   that developers can download and open directly in any browser after a CI run.

At the same time, ArchGuard's core principles impose strict constraints:

- **100 % offline, zero external runtime dependencies.** The generated file must
  work when opened via `file://` in an air-gapped environment: zero external
  CDNs, web fonts, analytics/trackers, or network calls.
- **No Node.js/npm build toolchain in `cargo build`.** The Rust workspace must
  continue to compile from source with Cargo alone.
- **Security and honesty.** Repository file names, symbols, and raw import lines
  are untrusted input; the bundle must be immune to XSS/HTML injection, must
  never leak absolute local filesystem paths or secret values, must display
  unmeasured `review_kpis` explicitly as *"Not measured"* (never `0`), and must
  surface every coverage gap and truncation transparently.
- **Determinism.** Two runs over the same repository snapshot must produce
  byte-identical HTML output.

## Decision

Introduce a **single, self-contained, offline interactive HTML bundle** exported
via `archguard report [PATH] --format html [--out FILE]`, Desktop
`File → Export → Interactive HTML report…`, and an opt-in CI workflow artifact
in `action.yml`. The existing Markdown output of `archguard report` (default
`--format text`) remains completely unchanged and byte-identical.

### 1. Security model: data-channel separation, strict CSP, and redaction

Every repository string (module names, file paths, raw import lines, finding
messages, service/table/contract names, diagnostics) is treated as untrusted
input:

1. **Single canonical JSON data island.** All dynamic analysis data is
   serialized as canonical JSON inside a non-executable element:
   `<script type="application/json" id="archguard-data">…</script>`.
2. **Lossless script-context escaping.** Before embedding JSON into the script
   tag, `escape_json_for_script` replaces every `<` with `\u003c`, `>` with
   `\u003e`, `&` with `\u0026`, U+2028 with `\u2028`, and U+2029 with `\u2029`.
   This makes `</script>`, `<!--`, `-->`, and embedded HTML tag breakouts
   structurally impossible while remaining 100 % lossless under `JSON.parse()`.
   Any text placed in `<title>` or `<noscript>` is escaped with
   `escape_html_text` (`&`, `<`, `>`, `"`, `'`).
3. **Strict Content-Security-Policy with script SHA-256 hash.** The document
   emits a `<meta http-equiv="Content-Security-Policy">` header:
   ```text
   default-src 'none'; script-src 'sha256-<BASE64>'; style-src 'unsafe-inline'; img-src data:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';
   ```
   `archguard-report` computes the SHA-256 digest (using the workspace's
   existing `sha2` crate) of the exact concatenated static JavaScript bundle at
   render time and embeds its base64 hash into `script-src`. Because the
   application uses zero `eval`, zero `new Function`, zero inline event
   handlers (`onclick=…`), and zero dynamic script creation, `script-src` needs
   no `'unsafe-inline'`. `style-src 'unsafe-inline'` permits the embedded
   stylesheet and safe CSS custom-property/layout updates.
4. **Zero-`innerHTML` DOM discipline.** All browser UI code constructs DOM and
   SVG nodes exclusively via `document.createElement`, `document.createElementNS`,
   `document.createTextNode`, `element.textContent`, and allowlisted static
   attribute names. `innerHTML`, `outerHTML`, `insertAdjacentHTML`,
   `document.write`, `eval`, `new Function`, `fetch`, `XMLHttpRequest`,
   `WebSocket`, and `http://`/`https://` runtime URLs are forbidden and guarded
   by a Rust unit test scanning all embedded assets.
5. **Path and secret redaction.**
   - `meta.project` carries only the project directory basename (matching
     `share_report.rs`), never an absolute local path.
   - All file and evidence paths are repository-relative; the engine assembler
     verifies and strips any accidental local root prefix before serialization.
   - Security data includes only Trivy advisory summaries and sanitized
     `ConfigurationFinding` metadata (rule, severity, file, line, key, engine)
     — never raw passwords, connection strings, tokens, or environment values.

### 2. Determinism

Running `archguard report --format html` twice on the same repository snapshot
produces **byte-identical HTML**:

- **No wall-clock timestamp.** Unlike the Markdown `share_report` (which stamps
  `SystemTime::now()`), the HTML bundle never calls `SystemTime::now()`. It
  records `meta.revision` (`git rev-parse --short HEAD`, or `null` outside Git)
  and `meta.commit_date` (`git show -s --format=%cI HEAD`, deterministic for a
  commit, or `null` outside Git).
- **Deterministic collections and IDs.** All maps use `BTreeMap`; all slices
  are canonically sorted before serialization; all DOM, SVG, and payload IDs
  are deterministic indices or stable identifiers (`scc-1`, `n0`, `e0`), never
  random UUIDs or `HashMap` iteration order.
- **Deterministic browser layouts.** Both the Dependency Explorer and the
  Service & Datastore Map compute purely deterministic layered/columnar
  coordinates (condensation rank + barycenter ordering with lexicographic
  tie-breaking) — never randomized force-directed layouts.

### 3. Asset pipeline without Node.js in `cargo build`

All frontend assets live as plain, hand-authored static files under
`crates/archguard-report/src/html_assets/` and are compiled directly into the
binary via Rust's `include_str!`:

- `template.html` — minimal semantic HTML5 shell with CSP placeholder,
  `<style>`, `<noscript>` summary fallback, data island, and single `<script>`.
- `report.css` — CSS custom properties for Light/Dark themes, responsive layout,
  and `@media print` print/PDF stylesheet.
- `i18n.js` — complete DE/EN string catalog (verified by a Rust test for 100 %
  key parity between `de` and `en`).
- `core.js` — JSON parsing, safe DOM helpers (`el`, `svgEl`, `text`), state
  store, theme/language controller, and shared Edge Evidence Inspector.
- `overview.js` — View 1 (Overview / KPI Dashboard, Evidence Gaps, Gate
  Findings, Review Priorities, Scans).
- `graph.js` — View 2 (Dependency & Cycle Explorer with deterministic SVG
  layout, pan/zoom, SCC filter, Suggested Cuts).
- `dsm.js` — View 3 (HiDPI `<canvas>` DSM with hover crosshair, cycle
  highlighting, zoom, and prefix/SCC collapse).
- `services.js` — View 4 (Service & Datastore Map, Shared Tables, API/Data
  Contracts).
- `app.js` — tab router, keyboard navigation, print trigger, and bootstrap.

No `npm`, `node`, bundler, TypeScript compiler, or external JS library is
required to build or test the workspace. Each JS file stays modular and adheres
to the repository's compactness ceilings (`scripts/hooks/compact_metrics.py`:
functions ≤ 60 source lines, cyclomatic ≤ 15, cognitive ≤ 20, nesting ≤ 4,
parameters ≤ 6, ≤ 20 functions per file).

### 4. Interactive views in the bundle

All views read exclusively from the single `#archguard-data` JSON payload
(`schema_version: 1`):

#### 4.1 Overview / KPI Dashboard (`overview.js`)
- Project metadata bar: project name, Git revision, commit date (when
  available), analysis scope (`source roots …, modules at depth N`), ArchGuard
  version, and Gate status badge (`pass` / `fail`).
- Core structural summary cards: modules, dependencies, cycles (`sccs`,
  `largest_scc`), layer violations, Lakos ACD and NCCD.
- **`review_kpis` cards with strict "Not measured" semantics:** every `Option`
  field that is `null` renders an explicit *"Not measured"* / *"Nicht gemessen"*
  pill — never `0` or an inferred clean state. Covers composite Health Index
  (score, green/yellow/red Ampel, trend delta, part breakdown), Tangledness,
  Hub Concentration (Gini + top-5 share), Stable-Dependency Violations (with
  expandable `file:line` evidence and `—` for `null` instabilities), Martin A/I
  Zones, Layer Drift, Debt Marker Density (TODO/FIXME/HACK/XXX breakdown),
  Risk-Weighted Coverage Gaps, and External Dependencies (`stale_count` as
  *"Not measured"* when unimported).
- **Evidence Gaps Banner:** prominent collapsible banner surfacing every
  coverage caveat (import-only languages / missing compiler-backed calls,
  missing Git history, cycle sampling limits, unimported Trivy/SARIF scans,
  incomplete service topology diagnostics, and every HTML size-budget
  truncation).
- **Gate Findings Table:** searchable and filterable by severity (`error`,
  `warning`, `info`) and kind (`layer_violation`, `dependency_rule`,
  `ownership_rule`, `metric_threshold`, `license`, `convention`,
  `search_quality`, …), with expandable `file:line` evidence.
- **Review Priorities & Imported Scans:** top review priority modules (rank,
  score, priority, reasons) plus optional Quality and Security scan summaries.

#### 4.2 Dependency & Cycle Explorer (`graph.js`)
- Filter bar: live module search, SCC selector (`All`, `Cycles only`, or any
  specific `scc-N`), layer-violation toggle, and node focus (1-hop
  neighborhood).
- Deterministic layered SVG graph with pan/zoom controls and synced sortable
  edge list; cyclic edges are visually distinct from acyclic edges.
- Clicking any edge opens the **Evidence Inspector** showing concrete
  `file:line` source locations and raw import lines, plus the exact total
  reference count (`Edge::weight()`, F12) and an explicit *"truncated"* label
  whenever `weight > refs.len()`.
- Selecting a cycle displays its members, sampling caveats (`cycles_sampled`,
  `budget_exhausted`/`complete`), and ranked **Suggested Cuts** (`from → to`,
  `score`, `reason`), each linked directly to the underlying edge evidence.

#### 4.3 Interactive DSM (`dsm.js`)
- Uses the reverse topological condensation order and cyclic-edge set computed
  by `archguard_analysis::dsm_layout` (sinks first, SCC members adjacent, cycle
  back-edges above the diagonal marked with `*`).
- Rendered on a HiDPI HTML5 `<canvas>` for smooth hover and zoom even at
  120 × 120 cells, paired with accessible selection and keyboard navigation:
  - **Hover crosshair** highlighting active row/column labels and showing a
    detail tooltip (`row → col`, exact weight, cyclic indicator).
  - **Cycle highlighting** framing SCC blocks along the diagonal and accenting
    back-edges above the diagonal.
  - **Zoom & Prefix/SCC Collapse:** cell zoom controls (`-`, `+`, `Fit`) and
    collapsible parent-prefix or SCC groups that dynamically re-aggregate cell
    weights and cycle flags in the browser.
  - **Click-to-inspect:** clicking any non-zero cell opens the shared Edge
    Evidence Inspector with `file:line` references.

#### 4.4 Service & Datastore Map (`services.js`)
- Active whenever `ServiceTopology` or contracts contain at least one service,
  project, datastore, or contract; otherwise shows an honest empty state.
- Deterministic multi-column SVG map connecting Services/Projects,
  service-to-service dependencies (with service cycles highlighted), Datastores
  (engine badges), and **Shared Databases / Shared Tables** (explicitly marking
  shared writers vs. disjoint tables).
- **API & Data Contracts** section listing imported OpenAPI contracts
  (operations, breaking changes, consumers), GraphQL contracts/links, and an
  optional forward-compatible slot for ODCS Data Contracts
  ([ADR 0027](0027-data-contracts-and-semantic-models.md)).
- Search and click-to-focus on any service, datastore, table, or contract to
  inspect static evidence (`file:line`, `pointer`, sanitized `description`).

#### 4.5 Localization, theming, and print/PDF
- **DE/EN switcher:** live client-side toggle with zero reload; initial language
  defaults to `config.arc42.lang` (CLI) or the active UI language (Desktop).
- **Light/Dark theme:** CSS custom properties defaulting to
  `prefers-color-scheme`, toggleable in the header, triggering immediate Canvas
  DSM redraws. Any `localStorage` access is wrapped in `try/catch` so strict
  `file://` browser sandboxes never throw.
- **Print / PDF CSS (`@media print`):** enforces a high-contrast light palette,
  hides interactive toolbar controls, and expands summary sections (KPIs,
  Evidence Gaps, Findings, Cycles & Suggested Cuts, DSM snapshot, Services)
  with clean page breaks for `Print → Save as PDF`.

### 5. Size budget and scaling for large repositories

To keep the bundle responsive and well below **2 MiB** even on large codebases
(e.g., Apache Kafka with > 3 000 source files and hundreds of modules),
`HtmlBudget` applies explicit, deterministic caps during payload assembly in
`archguard-report`:

| Dimension | Default cap | Selection / aggregation rule | Truncation transparency |
| --- | ---: | --- | --- |
| Granularity | Module view (`run.view`) | Effective `modules.depth` cut (never dumps raw 3 000+ file graph) | Recorded in `meta.scope` |
| Graph nodes | 250 | All cyclic SCC nodes first, then highest total degree, lexicographic tie-break; excess folded into one synthetic remainder node | `truncations.graph_nodes { shown, total }` |
| Graph edges | 1 500 | Cyclic edges first, then finding-backed edges, then descending `weight`, then `(from, to)` | `truncations.graph_edges { shown, total }` |
| Evidence refs per edge | 10 | Preserves exact `Edge::weight()` total alongside capped `refs` sample | `edge.refs_truncated: true` |
| Total evidence refs | 3 000 | Allocated to cyclic & finding edges first, then descending edge weight | `truncations.evidence_refs { shown, total }` |
| DSM matrix nodes | 120 | Cyclic SCC members first + highest-degree modules, preserving `dsm_layout` order | `truncations.dsm_nodes { shown, total }` |
| Gate findings | 500 | Sorted by severity (`error < warning < info`) then `id` | `truncations.findings { shown, total }` |
| Review priorities | 50 | Ranked order from `ReviewReport` | `truncations.review_priorities { shown, total }` |
| Services / datastores / tables / contracts | 200 / 200 / 400 / 200 | Deterministic sort (shared/cyclic items prioritized) | `truncations.services` |

Every non-empty truncation automatically adds an entry to the Overview's
**Evidence Gaps Banner** and an inline *"truncated (shown X of Y)"* indicator in
the affected view.

### 6. Delivery surfaces: CLI, Desktop, and GitHub Action

1. **CLI (`archguard-cli`):**
   - Add `Format::Html` to `args::Format` (`--format html`).
   - Reject `--format html` in `export_cmd::standalone` for every subcommand
     other than `report` (mirroring `asciidoc` and `docx` for `doc`).
   - `archguard report [PATH]` (default `--format text`) continues to emit the
     existing Markdown report byte-identically.
   - `archguard report [PATH] --format html [--out FILE]` writes the HTML bundle
     to `FILE` (or stdout if `--out` is omitted and `-q` is not set).
2. **Desktop (`archguard-desktop` & `archguard-desktop-ui`):**
   - Add `MenuItem` `"Interactive HTML report…"` (DE: `"Interaktiver HTML-Bericht …"`)
     under `File → Export`, emitting `"report-html"`.
   - Add `Choice::HtmlReport` in `export_ui/choice.rs` (available from every
     view, default filename `"archguard-report.html"`).
   - Run `archguard_engine::share_report_html` on a background worker thread
     guarded by `Busy::begin()` (same slot as `Arc42` / `Report`).
3. **GitHub Action (`action.yml`):**
   - Add opt-in inputs (all backward-compatible defaults):
     - `html-report` (`'true'` | `'false'`, default `'false'`)
     - `html-report-file` (default `${{ runner.temp }}/archguard-report.html`)
     - `html-report-artifact` (artifact name for `actions/upload-artifact@v4`,
       default `'archguard-report'`; empty string skips upload)
   - Add output `html-report-file`.
   - Execute `scripts/action/report_html.sh` and upload the artifact **before**
     `Gate on archguard check` so failed architecture gates still publish the
     interactive HTML report for diagnosis.

### 7. Crate placement

No new workspace crate and no change to
[`scripts/checks/check_architecture.py`](../../scripts/checks/check_architecture.py)
or `ARCHITECTURE.md` §3.2 are required:

- **`archguard-report` (L1, allowed deps: `core`, `test-support`):** owns the
  `HtmlReportPayload` schema, `HtmlBudget` truncation logic, XSS-safe escaping,
  SHA-256 CSP hash generation (`sha2.workspace = true`, already in `Cargo.lock`),
  embedded `include_str!` assets under `src/html_assets/`, and
  `render_html_report`.
- **`archguard-engine` (L2, allowed deps include `core`, `analysis`, `report`,
  `services`):** owns `share_report_html`, which computes `dsm_layout` and
  `find_sccs`, gathers optional review/services/contracts/scans/gaps, strips
  local root paths, and invokes `archguard_report::render_html_report`.
- **`archguard-cli`, `archguard-desktop`, `archguard-desktop-ui` (L3):** thin
  command, menu, and save-dialog wiring only.

## Alternatives

- **Build the HTML UI with React/Svelte/Vite + Node.js.** Rejected: introduces a
  Node/npm toolchain and lockfile into `cargo build`, increases binary bloat and
  supply-chain surface, and makes offline builds harder. Modular vanilla JS +
  CSS embedded via `include_str!` keeps the workspace 100 % Rust/Cargo-native
  and easy to audit for XSS.
- **Embed Mermaid.js or D3.js minified bundles (~1–3 MiB) inside every HTML
  file.** Rejected: inflates every small project's report to megabytes, forces
  looser CSP rules (Mermaid relies on `innerHTML`/dynamic SVG parsing), and
  creates third-party vulnerability maintenance burden. Purpose-built SVG
  layered layout + Canvas DSM are tiny (< 40 KiB total JS+CSS), strictly
  deterministic, and enforce zero-`innerHTML`.
- **Use `script-src 'unsafe-inline'` instead of `'sha256-…'`.** Rejected as
  primary policy: computing the SHA-256 hash of our own static JS bundle in Rust
  takes ~15 lines with the workspace's existing `sha2` crate and blocks any
  injected script tag or inline handler as defense-in-depth.
- **Include wall-clock generation date in the HTML bundle.** Rejected: breaks
  byte-identical reproducibility across runs on the same commit/snapshot.
  Recording Git revision and commit date gives exact provenance without breaking
  determinism.
- **Render the DSM as an HTML `<table>` or SVG `<rect>` grid.** Rejected: a
  120 × 120 matrix creates 14 400+ DOM elements, causing sluggish hover
  crosshairs and theme switches. A HiDPI `<canvas>` renders 120 × 120 in a few
  milliseconds while remaining crisp on Retina displays.

## Consequences

- Teams gain a zero-install, offline, interactive architecture report that works
  identically from CLI, Desktop, and GitHub Actions artifacts.
- The `archguard` binary grows marginally (~35–50 KiB of uncompressed static
  HTML/CSS/JS via `include_str!`).
- Existing `archguard report` (Markdown) output, existing `action.yml` defaults,
  and all golden files remain byte-identical.
- Browser JS assets do not run inside `cargo test` without a browser engine;
  correctness is enforced through Rust payload/escaping/CSP/budget tests,
  static JS/CSS lint tests (forbidden sinks, i18n key parity, asset size), and
  optional Node syntax/unit checks in CI when available, supplemented by manual
  browser verification on real fixtures.

## Open points

- **ODCS / Apache Ossie cards (ADR 0027):** once ADR 0027 lands
  `ServiceTopology.data_contracts` and `semantic_models`, extend the Service &
  Datastore Map's contracts panel to render ODCS data contracts and drift
  indicators directly.
- **Trend / History sparklines:** a follow-up could optionally embed recent
  `.archguard/history/` snapshots as an Overview trend chart (keeping the
  default deterministic over the repo's saved history).
- **Standalone `--level file` override for small repos:** whether `archguard
  report --format html` should later allow opting into file-level detail for
  small projects (< 250 files) via a flag.

## History

- **2026-12-08:** Proposed as ADR 0030 covering interactive offline HTML report
  bundles, strict XSS/CSP security model, deterministic layout & output, size
  budgets, and CLI/Desktop/CI integration.
