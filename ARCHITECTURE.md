# Svelo — Architecture

[English](ARCHITECTURE.md) | [Deutsch](ARCHITECTURE_DE.md)

> Open-source CLI and MCP server for software architecture analysis: cycle
> detection, layer rules, coupling metrics and refactoring suggestions.

Architecture foundations and implementation reference. Usage and limitations:
[README.md](README.md). License: MIT OR Apache-2.0.

---

## 1. Purpose and scope

**Goal:** A single binary that

1. extracts a **hierarchical dependency graph** from a source tree (containment tree: system → modules → submodules → files),
2. calculates **cycles** (SCCs), **layer violations** and **coupling metrics** (Martin + Lakos: ACD/CCD/NCCD) at **every zoom level**,
3. supports **drill-down** from the system overview to individual import lines, in both a graph view and a dependency structure matrix (DSM),
4. suggests **specific edges to cut** and computes their effect by **simulation** (cut edge, move node, merge nodes) without changing code,
5. stores **snapshots** and outputs metrics across snapshots as a time series (`trend`),
6. **runs without configuration**: roots, languages, zoom depth and layers are inferred from the project; `svelo.toml` overrides inferred values and turns inferred rules into CI gates (Section 11),
7. exposes all of this through a **CLI** (CI support and exit codes) and **MCP over stdio** (for AI agents).

Section 15 describes the feature set.

**Analysis boundaries:**

- No general cross-language semantic model or universal DIP/LSP verification. Java, C#, TypeScript/JavaScript and Go add compiler-backed evidence with explicit coverage limits.
- Imported runtime/build observations are separate from static source evidence; they do not make static dependencies a complete runtime graph.
- Line-based import scanners remain distinct from compiler helpers. A future tree-sitter backend can implement the `Extractor` trait.
- The native desktop app (`svelo-desktop`, Slint) is the interactive view, see [ADR 0002](docs/adr/0002-native-desktop-ui.md); the browser web viewer was removed on 2026-11-19. The CLI draws the arc42 diagrams in the terminal (`svelo diagram`) and prints every analysis as JSON.

---

## 2. Guiding principles

| Principle | Consequence |
| --- | --- |
| **Acyclic crates** | Cargo workspace with separate crates; Cargo rejects cyclic crate dependencies at build time. CI additionally checks the allowed edges with `scripts/checks/check_architecture.py` (Section 12). |
| **Dependency sink** | Shared types live in `svelo-core` (layer 0, no workspace dependencies). Layer 1 crates have no dependencies on one another. |
| **Bounded response size** | MCP responses are truncated to a 4-KiB budget and paginated (Section 10.1). |
| **Summary first, details by ID** | No MCP tool returns the complete graph. List tools return IDs; `cycle_get`, `edge_evidence` and others return details. |
| **Inference before configuration** | Roots, languages, zoom depth and layers are inferred (Section 11). `svelo.toml` contains only deviations; an inferred rule becomes a CI gate only when written to the file ("promotion"). |
| **Deterministic** | All output is stably sorted. Required for golden-file tests, baseline comparisons and report diffs. |
| **One binary** | Rust, statically linked, no daemon. The analysis pipeline is single-threaded; `rayon` is not used. The graph database (Section 8) is the optional Cargo feature `db`. |
| **In-memory analysis, DB as mirror** | Graph algorithms run in memory on `petgraph`. Persistence, ad hoc queries and visualization use an embedded graph database with openCypher (Section 8). |

---

## 3. System overview

### 3.1 Analysis pipeline (data flow)

```mermaid
graph LR
    A[Source tree] --> B[Walker<br/>Find files]
    B --> C[Extractors<br/>Imports by language]
    C --> D[Resolver<br/>Resolve import targets]
    D --> E[GraphBuilder<br/>Containment tree + file edges]
    E --> V[Aggregate view<br/>Cut / zoom level]
    V --> F[Analyses<br/>SCC · Cycles · layers · metrics · Simulation]
    F --> G[Report<br/>Findings + suggestions]
    G --> H1[CLI output<br/>text · json · mermaid · dot · sarif]
    G --> H2[MCP tool responses<br/>paginated]
    G --> H3[Graph DB mirror<br/>openCypher · Explorer-UI]
```

### 3.2 Crate graph

```mermaid
graph TD
    subgraph L3["Layer 3 — Interfaces"]
        CLI["svelo-cli (bin + mcp)"]
        DESK["svelo-desktop (bin)"]
    end
    subgraph L2["Layer 2 — Orchestration"]
        ENG["svelo-engine"]
        SVC["svelo-services"]
        SEM["svelo-semantic"]
        FLOWS["svelo-flow-jvm · -dotnet · -python<br/>-web · -node · -server · -rust"]
        BCK["svelo-flow-backend"]
        CLK["svelo-flow-clike"]
        COM["svelo-flow-common"]
        TF["svelo-terraform"]
        SRCH["svelo-search"]
    end
    subgraph L1["Layer 1 — Domain logic"]
        EXT["svelo-extract"]
        ANA["svelo-analysis"]
        REP["svelo-report"]
        STO["svelo-store"]
    end
    subgraph L0["Layer 0 — Dependency sinks"]
        CORE["svelo-core"]
        UPD["svelo-update"]
        DUI["svelo-desktop-ui"]
        TSUP["svelo-test-support (dev)"]
    end

    CLI --> ENG
    CLI --> UPD
    DESK --> ENG
    DESK --> UPD
    DESK --> DUI
    ENG --> EXT
    ENG --> SVC
    ENG --> SEM
    ENG --> FLOWS
    ENG --> BCK
    ENG --> CLK
    ENG --> COM
    ENG --> SRCH
    SVC --> SRCH
    SVC --> TF
    SVC --> COM
    SVC --> ANA
    SVC --> CORE
    SEM --> TF
    SEM --> COM
    SEM --> EXT
    SEM --> ANA
    SEM --> CORE
    SRCH --> TF
    SRCH --> COM
    SRCH --> CORE
    TF --> COM
    TF --> CORE
    FLOWS --> COM
    FLOWS --> CORE
    FLOWS -->|jvm, dotnet| CLK
    FLOWS -->|server| EXT
    BCK --> CLK
    BCK --> COM
    BCK --> CORE
    CLK --> COM
    COM --> CORE
    ENG --> ANA
    ENG --> REP
    ENG --> STO
    ENG --> CORE
    EXT --> CORE
    ANA --> CORE
    REP --> CORE
    STO --> CORE
```

Inter-layer edges only lead from a higher to a lower layer; Layer 1 and Layer 3 have
no internal crate edges, while Layer 2 forms an acyclic orchestration DAG (`svelo-engine`
above `services`, `semantic`, `search`, `terraform`, `flow-*`, `flow-backend`, `flow-clike`,
and `flow-common`). The allowlist in `scripts/checks/check_architecture.py` is the complete
list of edges (the diagram groups the seven reader crates `svelo-flow-*` into one node; only
`-jvm` and `-dotnet` depend on `-clike`, and only `-server` depends on `svelo-extract`)
(Section 12). The stdio MCP server lives in `svelo-cli/src/mcp` ([ADR 0037](docs/adr/0037-mcp-module-in-cli.md));
the `svelo` binary starts it through the `svelo mcp` subcommand and a `[[dependency_rules]]`
guard (`cli-no-mcp-internals`) keeps CLI command modules decoupled from MCP internals.

---

### 3.3 Review, source evidence and organizational context

Shared data types live in `svelo-core`: `ReviewReport`/`ReviewSources`, `PerformanceReport`, declared
dependency/ownership rules and `ArchitectureContext`. Pure review computation
lives in `svelo-analysis/src/review.rs`. It receives the full graph, current
aggregation view and separately collected source evidence. The versioned score
and its limits are explained once in the
[review metrics](#review-metrics-and-their-limits).

`svelo-engine` collects Git file touches, line counts, CODEOWNERS assignments,
co-change and performance indicators. Git runs with fixed process arguments,
without a shell. Missing, shallow or limited Git history remains visible in the
report; source paths, lines and changes are optional, never zeros inferred from
missing data. Package churn sums file touches. Co-change uses bounded pair/commit
searches and reports excluded bulk commits and cutoff limits. Ownership uses the
last matching supported rule and reports incomplete coverage.

`performance.rs` combines source indicators with graph reachability and the
existing `javac` scanner. The scanner provides type kind, abstractness, visibility
and direct supertypes. Main-sequence metrics require complete Java coverage;
SCC values aggregate types and boundary edges. Interface candidates come from
internal project calls and transitive supertypes with line evidence. The
Python/JS import heuristic remains a limited scanner, requiring no additional
parser or project build. The longest entry chain is calculated on the
SCC-condensed DAG. None of these analyses measures runtime or guarantees build
parallelism.

The desktop app runs the same review calculation (`analyze_review`) on the rows
it shows. Original source identities continue linking virtual moves to their
source evidence. Performance, co-change and ownership remain labeled evidence
from the original report; the UI does not claim to rerun compiler/Git analysis
after a virtual operation. P1/P2 markers supplement existing cycle/direction
colors.

Explicit `dependency_rules` check source edges before view aggregation.
Ownership prohibitions and opt-in orphan findings feed the same `check` gate.
`check --base` analyzes a Git commit in a temporary directory with the same
current policy and module depth. New/resolved findings use content identities
rather than position-dependent display numbers. The relative ACD check accepts
only a Git base or snapshot with matching analysis scope, including project
filters/roots and module depth. Generated Markdown documentation is deterministic
and can be checked without writing files.

`ArchitectureContext` separates declared goals, constraints and decisions from
measured structure and findings. Missing intent is returned as a question; the
server does not invent organizational preferences. References remain data and
are not opened automatically. CLI and MCP use the same engine path. MCP responses
may be shortened by the response budget; CLI JSON reports include the selected
result lists, coverage and limits.

The shared review workflow lives in `svelo-engine/src/review_session.rs`.
It combines existing analyses and imports into a separate
`review_session::ReviewReport`; the existing `svelo-core::ReviewReport`
remains the structural priority report. Stable finding identities and evidence
fingerprints bind reasoned decisions to the analyzed state. Analysis and decision
revisions are checked again before import and recording. Individual project
files are written atomically; historical reviews use content-based filenames
without overwriting. CLI `review` and MCP `review_context` use the same report;
MCP reads the saved
state with freshness checks and progressing 4-KiB pagination. Workflow, file
formats, gate effects and evidence limits are in the
[review metrics](#review-metrics-and-their-limits).

## 4. Crate structure (Cargo workspace)

```text
svelo/
├── Cargo.toml                 # [workspace] members = crates/*
├── .svelo/svelo.toml      # architecture rules for this repository
├── crates/
│   ├── svelo-core/           # L0: types, no internal logic dependency
│   ├── svelo-update/         # L0: self-update from GitHub releases (CLI and desktop)
│   ├── svelo-desktop-ui/     # L0: generated Slint UI code and translations (ADR 0009)
│   ├── svelo-test-support/   # L0: dev-only shared test utilities (thread CPU clock for growth tests)
│   ├── svelo-extract/        # L1: Walker, Extractor trait, scanners (Java, Kotlin, C#, Py, TS/JS, PHP, Rust, Go, C++, Swift, Ruby, Scala), Resolver
│   ├── svelo-analysis/       # L1: SCC, cycles, metrics, layer rules, cut suggestions, baseline
│   ├── svelo-report/         # L1: Formatter (json, text, mermaid, dot, dsm, graphml, gexf, arc42, structurizr, pr-comment)
│   ├── svelo-store/          # L1: Graph DB mirror (openCypher), query guard
│   ├── svelo-flow-common/    # L2: reader substrate: extract context, discovery, no-follow reads, text lexers
│   ├── svelo-flow-clike/     # L2: Java/Kotlin/C# kernel: sources, declarations, lexing, handler sends
│   ├── svelo-flow-backend/   # L2: Spring and ASP.NET UI-flow driver, WebFlux
│   ├── svelo-flow-{jvm,dotnet,python,web,node,server,rust}/  # L2: framework readers per language family
│   ├── svelo-terraform/      # L2: Terraform HCL expression tools and module walker (ADR 0015)
│   ├── svelo-search/         # L2: Elasticsearch map: Terraform/template/code sources, merge, findings, graph (ADR 0025)
│   ├── svelo-services/       # L2: service topology, datastores, SQL/DDL tables, deployments, GraphQL contracts (ADR 0026)
│   ├── svelo-semantic/       # L2: compiler call/type analyzers, SCIP indexing, code metrics, performance, confinement (ADR 0026)
│   ├── svelo-engine/         # L2: load config, orchestrate pipeline, graph cache, UI-flow/domain/review facades
│   ├── svelo-cli/            # L3: Binary `svelo`, clap commands, and stdio MCP server (`src/mcp/`, ADR 0037)
│   └── svelo-desktop/        # L3: native desktop app (Slint)
├── fixtures/                  # test projects (ts-cyclic, py-layers, rs-clean, java-packages, …)
└── .github/workflows/ci.yml   # fmt, clippy, test, architecture check
```

| Crate | Responsibility | External dependencies |
| --- | --- | --- |
| `svelo-core` | `Node`, `Edge`, `Ref`, `Graph`, `GraphBuilder`, `Finding`, `Report`, `Config`, `SveloError`, `Excludes` | `globset`, `serde`, `serde_json`, `thiserror` |
| `svelo-update` | Latest-release lookup, version compare, size-limited download, `SHA256SUMS` check; CLI binary install and desktop package install (AppImage, `.app` from `.dmg`, `.msi`) | `ureq`, `sha2`, `tar`, `flate2`, `zip`, `self-replace` |
| `svelo-desktop-ui` | Rust code generated from the desktop app's Slint UI and bundled translations ([ADR 0009](docs/adr/0009-desktop-ui-crate.md)) | `slint`, `slint-build` |
| `svelo-test-support` | Dev-only thread CPU clock (`test_clock`) shared by growth-ratio tests across workspace crates | `rustix` (`time`, Unix), `windows-sys` (Windows) |
| `svelo-extract` | `.gitignore`-aware file discovery, `Extractor` trait, Java/Kotlin/C#/Python/TS/JS/PHP/Rust/Go/C++/Swift/Ruby/Scala scanners; two-stage resolution (path and declaration map/PSR-4) | `ignore`, `serde_json` |
| `svelo-analysis` | SCC, bounded cycle enumeration, fan-in/out, instability, layer checks, **layer inference (ranking and name affinity)**, cut scoring, baseline diff | `petgraph` |
| `svelo-report` | Serialize `Report` and `Graph` types into all output formats (JSON, text, Mermaid, DOT, DSM, GraphML, GEXF, arc42 Markdown/AsciiDoc/DOCX, Structurizr, PR comment) | `serde_json` |
| `svelo-store` | `LadybugStore` DB mirror, read-only openCypher queries, query sanitizer | `lbug = "=0.22.3"` (LadybugDB, only with Cargo feature `db`) |
| `svelo-flow-common` | Extract context, file discovery, no-follow reads/project writes, bounded subprocess execution, parallel chunking, text lexers (`lang_*`) | `ignore`, `tempfile`, `toml`, `rustix` |
| `svelo-flow-clike` | Source model, declarations, raw-text lexing and handler sends for Java, Kotlin and C# | none beyond `flow-common` |
| `svelo-flow-backend` | Spring and ASP.NET driver (one pass over `.cs`/`.java`/`.kt`), WebFlux routes | `roxmltree` |
| `svelo-flow-jvm`, `-dotnet`, `-python`, `-web`, `-node`, `-server`, `-rust` | One reader family each (ADR 0021, 0022); no reader crate depends on another | `serde`, `serde_yaml_ng`, `serde_json` as needed |
| `svelo-terraform` | Terraform HCL expression evaluation and module walker ([ADR 0015](docs/adr/0015-terraform-deployment-evidence.md)) | `hcl-edit` |
| `svelo-search` | Elasticsearch index/alias/template/code map, merge, findings and graph ([ADR 0025](docs/adr/0025-search-crate.md)) | `hcl-edit`, `serde_json`, `serde_yaml_ng` |
| `svelo-services` | Static service topology, datastores, SQL/DDL tables & access readers, Kubernetes/Helm/Terraform deployments, trace correlation, GraphQL contracts ([ADR 0026](docs/adr/0026-engine-domain-crates.md)) | `sqlparser`, `hcl-edit`, `roxmltree`, `serde`, `serde_json`, `serde_yaml_ng`, `sha2`, `ignore`, `tempfile`, `toml`, `tracing`, `rustix` |
| `svelo-semantic` | Compiler-backed call/type extraction, Rust SCIP indexing, Rust import resolution, code metrics, class cohesion, structural performance, source fingerprinting, compiler confinement ([ADR 0026](docs/adr/0026-engine-domain-crates.md)) | `scip`, `protobuf`, `syn`, `quote`, `proc-macro2`, `hcl-edit`, `serde`, `serde_json`, `sha2`, `ignore`, `tempfile`, `toml`, `tracing`, `landlock` (Linux), `windows-sys` (Windows) |
| `svelo-engine` | `analyze(path, config) -> Report`, config parsing **and declared/derived/default resolution** (Section 11), graph cache, UI-flow/domain/review/arc42 orchestration, DB sync | `toml`, `serde`, `serde_json`, `serde_yaml_ng`, `globset`, `ignore`, `sha2`, `roxmltree`, `tempfile`, `tracing`, `tracing-subscriber`, `rustix` |
| `svelo-cli` | Argument parsing, exit codes, format selection, and integrated stdio MCP server/tools (`src/mcp/`, [ADR 0037](docs/adr/0037-mcp-module-in-cli.md)) | `clap`, `anyhow`, `rmcp` (official MCP Rust SDK), `tokio` (only in `src/mcp`), `schemars` |
| `svelo-desktop` | Native desktop app on the engine API ([ADR 0002](docs/adr/0002-native-desktop-ui.md)) | `slint`, `rfd` |

`tokio` is a direct dependency of `svelo-cli` only (confined to its `mcp` module).
`svelo-engine` and layers 0–1 are synchronous.

---

## 5. Data model (in `svelo-core`, canonical JSON)

```jsonc
// Graph (schema_version for forward compatibility)
{
  "schema_version": 1,
  "root": "/abs/projekt",
  "nodes": [                                // containment tree using parent pointers
    { "id": 0, "name": "app",                     "kind": "module", "parent": null },
    { "id": 1, "name": "app/billing",             "kind": "module", "parent": 0 },
    { "id": 2, "name": "app/billing/invoice.ts",  "kind": "file",   "parent": 1, "lang": "ts" },
    { "id": 3, "name": "domain",                  "kind": "module", "parent": null },
    { "id": 4, "name": "domain/money.ts",         "kind": "file",   "parent": 3, "lang": "ts" }
  ],
  "edges": [                                // edges ONLY between file nodes
    { "from": 2, "to": 4,
      "refs": [                             // evidence: each concrete import site
        { "file": "src/app/billing/invoice.ts", "line": 4,
          "raw": "import { Money } from \"../../domain/money\";" }
      ] }
  ]
}
```

### 5.1 Containment hierarchy

The graph is **always extracted at file level**. A tree of `module` nodes with
`parent` pointers sits above it (system → modules → submodules → files). The
hierarchy source is **language-dependent** (Section 6.1):

- **Physical** (directory tree): TypeScript/JS, Python and Rust use the directory path as the module.
- **Logical** (package/namespace declaration): Java, C# and PHP use `package a.b;` or `namespace A.B;`, not the directory; in C#, namespace and directory may differ.
  Below the repository root, the directory of the nearest build manifest (`pom.xml`, `build.gradle(.kts)`, `*.csproj`, `composer.json`) comes first: `functions/search/de/x/App.java`. Projects of a monorepo that share a package stay apart, and imports bind inside their own project first (ADR 0010).

Node names are normalized module paths (`a/b/…`). Edges connect `file` nodes. If
a symbolic import cannot be assigned to a file (for example `import a.b.*` or a
C# namespace containing many files), its edge ends at the package's
**pseudo-file node `a/b/*`**, keeping aggregation uniform. Every coarser level
is produced by aggregation.

### 5.2 Views and zoom

A **view** is a *cut* through the tree: a set of visible nodes such that each file
node has exactly one visible ancestor (default depth: `modules.depth`).
`aggregate(graph, cut)` projects all file edges onto visible ancestors, sums
reference counts and retains an evidence sample, returning **another `Graph`**.

Because every view is a `Graph`, SCC, layer checks, metrics, DSM and simulation
run at every zoom level without level-specific code.

- **Zoom in** = `expand(node)`: replace the node in the cut with its children, allowing a module cycle to be expanded to the responsible files and import lines.
- **Zoom out** = `collapse(node)`: collapse children back into their parent.
- **Stateless:** clients (MCP agent) send the expanded-node list; the server keeps no session.

```jsonc
// Finding (part of the report)
{
  "kind": "cycle",                          // "cycle" | "layer_violation" | "metric_threshold"
  "id": "scc-3",
  "severity": "error",                      // "error" | "warning" | "info"
  "nodes": ["app/billing", "domain/money", "app/tax"],
  "edge_count": 5,
  "cycles_sampled": 4,                      // bounded enumeration; see Section 7
  "suggested_cuts": [
    { "from": "domain/money", "to": "app/tax", "score": 0.91,
      "reason": "Only 1 import site; cutting breaks 4 of 4 cycles. Dependency inversion candidate: define an interface in domain and implement it in app/tax." }
  ]
}
```

```jsonc
// Report = result of a complete run
{
  "schema_version": 1,
  "summary": { "nodes": 142, "edges": 519, "sccs": 2, "largest_scc": 7,
               "layer_violations": 3, "status": "fail" },
  "config": { "project": "derived", "modules": "derived", "layers": "mixed",
              "rules": "default", "store": "default" },   // provenance by section:
                                                          // declared | derived | default | mixed (Section 11)
  "findings": [ /* Finding[] , stably sorted by severity, then id */ ],
  "metrics": { /* per module: fan_in, fan_out, instability, in_cycle */ }
}
```

**Rules:** IDs are internal integers (interned by `GraphBuilder`); external
identities are always names (source-root-relative paths). Edges are deduplicated
and their `refs` merged. Edges connect only `file` nodes. All lists are stably sorted.

---

## 6. Analysis pipeline (in `svelo-engine`)

1. **Load declarations:** read project config using the [file priority](site/docs/configuration.html#precedence). Sections and values not written there take their documented default (Section 11); a section header without values declares nothing. Resolution: `declared ⇐ derived ⇐ default`.
2. **Infer project setup:** if `[project]` is absent, infer source roots and languages from manifests (PSR-4, `Cargo.toml`, tsconfig, pyproject) and extension statistics (Section 7, "Project inference").
3. **Walk:** use the `ignore` crate (respecting `.gitignore`), filtering known extensions and `exclude` globs (root-anchored; a matched directory is pruned with everything below it, a trailing `/` matches directories only; one rule in `svelo_core::Excludes`).
4. **Extract:** the scanner for each file yields imports (`RawImport` with `TargetSpec::Path` for relative paths or `TargetSpec::Symbol` for package/namespace imports) **and** declarations (the file's `package`/`namespace`).
5. **Resolve in two stages:** resolve path specs against the file tree and symbol specs against the **declaration map** (module path → declaring files, supplemented by PHP PSR-4 mappings from `composer.json`). A unique file gives a file edge; a known package gives a pseudo-node `package/*`; no match means external, a warning and no edge.
6. **Build the graph:** `GraphBuilder` creates each file node **and its directory ancestor chain** (`ensure_path`); edges are file → file only (interning, deduplication, discard self-edges).
7. **Complete config inference:** if `[modules].depth` is absent, choose depth for a target module count; infer `[[layers]]` rankings from the graph (Section 7, "Layer inference"), with declared entries overriding **by layer name**. This produces effective config; its provenance goes into `Report.config` (Section 11).
8. **Aggregate the view:** use a default cut at inferred or declared `modules.depth`, or `--level file` / `--expand …`. The view is itself a `Graph` (Section 5.2).
9. **Analyze:** SCC → bounded cycle sampling → layer check (declared ⇒ `Error`, derived ⇒ `Info`, Section 11) → metrics → cut suggestions → optional baseline diff / simulation. The display view does not change the configured gate level; file-cycle and metric gates are evaluated independently.
10. **Produce the report** and return it to the interface (CLI formatter or MCP tool).
11. **Cache (optional):** CLI and MCP use `analyze_run` with the same effective config/provenance. The cache atomically stores graph, warnings and complete extraction identity.
12. **DB sync (optional, `db` feature):** mirror graph and findings to `.svelo/graph.db` (Section 8) for Cypher queries and explorer visualization.

### 6.1 Import scanners and hierarchy

| Language | Hierarchy source | Captured imports | Resolution |
| --- | --- | --- | --- |
| **Java** | `package a.b;` (logical) | `import a.b.C;`, `import static`, `import a.b.*;`, qualified names `com.a.B` in code | Match class name within package; otherwise pseudo-node `a/b/*`; qualified names only to a type file of a declared package |
| **Kotlin** | `package a.b` (logical, shared with Java) | `import a.b.C`, `import a.b.C as D`, `import a.b.*`, qualified names `com.a.B` in code; `kotlin.*`/`kotlinx.*`/`java.*`/`javax.*` ignored | As Java, against Java and Kotlin files; a top-level function without a file of its name resolves to the package pseudo-node |
| **Scala** | `package a.b`, chained and nested clauses add up (logical, shared with Java and Kotlin) | `import a.b.C`, `import a.b.{C, D => E}`, `import a.b.C as D`, `import a.b._`/`*`, given imports, qualified names `com.a.B` in code; `scala.*`/`java.*`/`javax.*` ignored | As Java, against Java, Kotlin and Scala files; a top-level def resolves to the package pseudo-node (ADR 0020) |
| **C#** | `namespace A.B;` / `namespace A.B { }` (logical; may differ from directory) | `using A.B;`, `using static`, alias `using X = A.B.C;`, `global using`, qualified names `A.B.C` in code | Namespace pseudo-node `A/B/*`; unique file when possible; qualified names only to a type file of a declared namespace |
| **Python** | Directory/file (physical, `__init__.py` packages) | `import a.b`, `from a.b import x`, relative `from . import y` | Absolute: module-path match (`a/b.py`, `a/b/__init__.py`); relative: path |
| **TypeScript/JS** | Directory (physical) | `import … from`, `export … from`, `require()`, dynamic `import()` | Relative paths (tsconfig path aliases: v1.1) |
| **PHP** | `namespace A\B;` plus PSR-4 from `composer.json` (logical) | `use A\B\C;` including grouped syntax and `use function/const`, `require`/`include`, fully qualified names `\A\B\C` in code | PSR-4 → file; otherwise pseudo-node; `require` as path |
| **Rust** | Module tree (`mod`/file, physical) | `use crate::…`, `use super::…`, `mod x;`, paths in code such as `crate::a::B::new()` | Module-path match; workspace crates through local `Cargo.toml` dependencies |

Python adds a syntax-only helper on the standard `ast` module (`svelo-engine/src/python_calls.rs`), run with `-I -S`; its counting rules mirror the Rust syntax analyzer. PHP uses the token scanner `svelo-extract/src/php_structure.rs` with the same rules and needs no PHP installation. Rust call targets come from `rust-analyzer scip` (`svelo-engine/src/rust_scip.rs`) after `SVELO_TRUST_PROJECT_COMPILER=1`, with the build-script command replaced so no project code runs; SCIP names each symbol, the `syn` call sites decide what is a call. Rust type relations (`svelo-engine/src/rust_types.rs`) need no opt-in: traits are abstract, `impl Trait for Type` and supertraits resolve through the module tree of `rust_imports.rs`; the same SCIP index, when present, decides trait targets and lists each type's references in fields, signatures and impl bodies as type uses. Files with item macro invocations or syntax errors carry an `unknown` class without abstractness.

Go additionally uses module/package imports and a Go SDK parser/type helper.
Its semantic model includes packages, structs, interfaces and function groups,
with complexity and WMC measurements. Dynamic/external unresolved calls retain
partial coverage; DIT/NOC are not applicable. Compiler helpers for Java, C# and
TypeScript/JavaScript likewise supplement import evidence; the README documents
current coverage and requirements.

The scanners in `svelo-extract` are line-based with lexical shielding and
implement the `Extractor` trait (`svelo-extract/src/extract.rs`).
`registry()` registers them; scanners do not import one another. A new language
requires a new scanner and an entry in `registry()`. Rust import edges come from
the `syn`-based resolver in `svelo-engine/src/rust_imports.rs`, which also
links paths written in code and imports of local workspace crates.

---

## 7. Algorithms

| Problem | Method | Rationale |
| --- | --- | --- |
| Cycle detection | **Kosaraju SCC** (`petgraph::algo::kosaraju_scc`), O(V+E), iterative, so long dependency chains do not overflow the stack | Implementation from `petgraph` |
| Cycle enumeration | Root-bounded DFS **within** each SCC with edge, result and length budgets; `sampling` reports limits/completeness | Sample search remains bounded even when no short cycle is found; SCC detection remains independent |
| Cut suggestions | Greedy heuristic: per SCC edge, `score = (broken sampled cycles / total cycles) × 1/(1 + ln(ref_count))`; fewer import sites yield a higher score | Heuristic for the NP-hard minimum feedback arc set; each suggestion carries a score and a reason text |
| Metrics | Fan-in (Ca), fan-out (Ce), instability `I = Ce/(Ca+Ce)`, cycle participation %, SCC size distribution | Martin metrics; computed from graph edges only |
| Hierarchy aggregation | `aggregate(Graph, Cut) -> Graph`: project file edges onto visible ancestors and sum reference counts | Views are `Graph` instances; all analyses run at every zoom level |
| ACD / CCD / NCCD | "Depends-upon" sets through reachability DFS; CCD = Σ, ACD = CCD/n, NCCD = CCD normalized against a binary tree | Lakos coupling measures; computed from graph edges only |
| Simulation | Apply `SimOp { CutEdge, MoveNode, Merge }` to a graph copy, rerun analyses and diff findings/metrics. **SimOp JSON is the universal contract**: the desktop simulation's export, CLI (`simulate --ops`) and agents (MCP `simulate`) produce and consume exactly the same format | Computes the effect of a structural change before the code change; one format for desktop, CLI and MCP |
| Layer checks | Map nodes to layers by name globs (`globset`); an edge is allowed iff its target layer belongs to the source layer's `may_depend_on` (direct edges only, no transitivity needed). Severity follows provenance: declared ⇒ `Error`, derived ⇒ `Info` (promotion, Section 11) | Only direct edges are checked; inferred layers do not fail `check` |
| **Layer inference** | SCC condensation → longest-path ranking on the condensed DAG (`rank = 1 + max(dependency ranks)`, sinks = 0). A name-affinity table (`core\|domain\|model\|entity\|shared` at the bottom, `app\|service\|usecase\|logic\|feature` in the middle, `api\|ui\|cli\|web\|controller\|http` at the top) names ranks. Modules **in** SCCs cannot be ranked: an informational "cycle prevents layering" finding replaces layer violations | Provides layers without configuration; a longest-path ranking is defined only on a DAG |
| **Project inference** | Manifest inspection (`composer.json` PSR-4, `Cargo.toml`, `tsconfig.json`, `pyproject.toml`/`setup.py`, `pom.xml`) plus extension statistics over discovered files; declared values always win | Source roots and languages without a `[project]` section |
| Baseline | Cycle hash = SHA-256 over sorted SCC node names; diff = new/removed hashes | The baseline only stops the cycle finding of a known cycle hash; new cycle hashes fail `check`. Metric gates such as `max_scc_size` stay active, so a known cycle still fails `check` until it is fixed |

---

## 8. Graph storage, queries and visualization

Analysis algorithms (Section 7) run in memory on `petgraph` and do not read from
the database. `svelo-store` mirrors the graph and analysis results into an
embedded graph database for persistence, ad hoc queries and visualization.

### 8.1 Backend: LadybugDB behind a trait

The backend is **[LadybugDB](https://ladybugdb.com/)**: an embedded, column-oriented,
MIT-licensed openCypher database without a server process. It is the maintained
successor of Kuzu, which was archived in October 2025, and keeps its Cypher
dialect. Its storage format (version 49 in 0.22.x) cannot read Kuzu 0.11.3 files
(version 39).

Implementation:

1. **Direct dependency on the one backend:** CLI and MCP call `LadybugStore::{sync, query, record_snapshot}` directly. *Changed 2026-11-09:* the former `GraphStore` trait (and the unused `NullStore`) had a single implementation and was removed (YAGNI). A second backend would bring the trait back together with its second implementation.
2. **Binding:** pinned `lbug = "=0.22.3"`, LadybugDB's official Rust crate, built from the crate's C++ sources (`LBUG_BUILD_FROM_SOURCE` in `.cargo/config.toml`; needs CMake and OpenSSL 3). A `graph.db` written by the former `kuzu = "=0.11.3"` backend cannot be opened: delete `.svelo/graph.db*` and run `svelo db sync` again. Trend snapshots stored in the old file are lost.
3. **Optional Cargo feature `db`:** the C++ backend increases build time and binary size. Without `db`, only the `db` commands and `graph_query` are absent; all analyses are included. Release archives contain the build without `db` ([RELEASES.md](RELEASES.md)); `cargo build -p svelo-cli --features db` adds it.
4. **Read-only external access:** CLI/MCP queries pass through a sanitizer allowing only `MATCH`/`RETURN` and enforcing `LIMIT`. Only `sync` can write.

### 8.2 DB schema

```cypher
CREATE NODE TABLE module(name STRING PRIMARY KEY, lang STRING, layer STRING,
                         fan_in INT64, fan_out INT64, instability DOUBLE, in_cycle BOOLEAN);
CREATE REL  TABLE depends_on(FROM module TO module, ref_count INT64, cyclic BOOLEAN);
CREATE NODE TABLE finding(id STRING PRIMARY KEY, kind STRING, severity STRING, detail STRING);
CREATE REL  TABLE involves(FROM finding TO module);
```

`sync` is idempotent: clear tables and refill them. Example queries:

```cypher
// Which modules belong to a cycle?
MATCH (f:finding {kind: "cycle"})-[:involves]->(m:module) RETURN f.id, m.name;

// Hotspots: unstable AND in a cycle
MATCH (m:module) WHERE m.in_cycle AND m.instability > 0.7
RETURN m.name, m.fan_out ORDER BY m.fan_out DESC LIMIT 10;

// What depends transitively on domain/money? (variable-length path)
MATCH (a:module)-[:depends_on*1..4]->(b:module {name: "domain/money"})
RETURN DISTINCT a.name LIMIT 25;
```

### 8.3 Visualization options

| Option | Purpose | Setup |
| --- | --- | --- |
| `svelo graph --format mermaid\|dot` | Documentation, PR comments, READMEs | None (text output) |
| `svelo-desktop [PATH]` | **Desktop app**: World view, graph/tree, matrix, calls, services, quality, security and arc42 with explicit simulation and SimOp export | Install the desktop app |
| `svelo diagram [PATH] [ID]` | The arc42 diagram catalogue and one diagram drawn in the terminal | None (text output) |
| Ladybug Explorer web UI on `.svelo/graph.db` | Interactive Cypher exploration and graph rendering | Start a Docker container |
| [G.V()](https://gdotv.com/) on `.svelo/graph.db` | Graph IDE: query editor, layouts, debugging | Desktop app |
| `svelo graph --format graphml\|gexf` → Gephi Lite / yEd | Large graphs, layout algorithms, cluster analysis | Import the file |

---

## 9. CLI specification

One binary: `svelo`. Global flags: `--config <path>`, `--format`
(default `text`), `--quiet`, `-v`. For reproducible comparisons without layer
inference, set `derive_layers = false` in the config.

The command catalog is in [site/docs/cli.html](site/docs/cli.html); the
everyday commands are in [README.md](README.md#quickstart).
`svelo --help` and `svelo <command> --help` show the exact arguments.

**Exit codes:** `0` success · `1` violations found (`check`, `cycles --fail-on-found`; `security --fail-on-found` also counts configuration findings)
· `2` usage error · `3` analysis error, such as an unreadable path.

CI example: `svelo check . --baseline --format sarif > svelo.sarif`

---

## 10. MCP specification

Transport: **stdio**, the standard for local agents. Register `svelo mcp
--root .` as the server command in your MCP client. The canonical server root
bounds all project, baseline and DB paths, including symlink targets. Relative
arguments resolve against this root, not the process working directory. Only CLI
calls may freely choose other projects. The SDK is `rmcp`, the official Model
Context Protocol Rust SDK. Each tool has a JSON schema (`schemars`) and a
description with an example. Tool descriptions are loaded into the agent's
context and are therefore short.

**Profiles:** `svelo mcp` starts with `--profile compact` (default since 0.5): ten
read-only tools (`preflight`, `change_context`, `validate_plan`,
`architecture_atlas`, `inspect`, `simulate`, `check`, `compare`, `verify_brief`,
`development_guide`) with compact schemas and the `compact` wire format.
`--profile full` exposes all tools, including UI-flow, domain, runtime and
review-decision tools. Decision: ADR 0031; the default changed from `full` to
`compact` after it was written.

### 10.1 Response limits

- Lists are truncated to a **4-KiB budget**; individual large texts may exceed it.
- Truncated responses carry `"truncated": true`; paginated tools also provide `"next_offset"`. Top-N tools have no generic offset pagination.
- No tool returns the raw graph; drill-down uses IDs.
- Each tool scans as needed (with cache); there is no prescribed call order.

### 10.2 Tool interface

The server reports its current tools and their schemas through MCP
`tools/list`; the definitions are in `crates/svelo-cli/src/mcp/`. Response limits
are in Section 10.1. Finding queries share `generate_review` with the CLI; they
neither introduce a second error classification nor save reviews or decisions.

### 10.3 Typical agent workflow

```text
Agent: preflight { targets: ["<file>"] }      → risk signals: layers, impact, tests, hotspots
Agent: change_context { targets: ["<file>"] } → callers, dependencies, policies and evidence
Agent: validate_plan { ops: [...] }           → planned nodes/edges against layers, cycles and rules
Agent: *edits code and runs appropriate tests*
Agent: check {}                               → current gate status
Agent: compare { base: "main" }               → new and resolved findings against the base
```

This is the `compact` profile. In the `full` profile, `architecture_findings` and
`architecture_finding` list findings with stable IDs and drill into one finding.

---

## 11. Configuration (`svelo.toml`)

Default paths, legacy compatibility and analysis data storage are described in
[project conventions](site/docs/configuration.html#project-files).

**Resolution: `declared ⇐ derived ⇐ default`.** Each value comes first from
`svelo.toml`, otherwise from the analyzed project, otherwise from its default.
A run does not require `svelo.toml`. The file contains only deviations from
inference and inferred rules that should act as CI gates. Per-section provenance appears in the report's `config` block (Section 5);
`svelo config` and MCP `config_view` show for each value whether it is
declared, derived or default.

| Section | Inference when not declared |
| --- | --- |
| `[project]` | Roots and languages from manifests (PSR-4, `Cargo.toml`, tsconfig, pyproject, pom) and extension statistics (Section 7); default `exclude` |
| `[modules].depth` | Depth targeting roughly 10–100 visible module nodes |
| `[[layers]]` | Longest-path ranking on the SCC-condensed graph plus name affinity (Section 7) |
| `[rules]` | Not inferred: `deny_cycles`/`max_scc_size` have defaults, all other gates are off (`0`); `init` writes measured values as commented-out suggestions |
| `[store]` | Defaults |

**Layer severity.** Layers inferred from a graph produce no violation on the
same graph. The severity of a `LayerViolation` therefore depends on where the
layer definition comes from:

| Layer provenance | `LayerViolation` severity | `check` behavior |
| --- | --- | --- |
| Derived (absent from `svelo.toml`) | `Info` | Remains `pass` |
| Declared (`svelo.toml`) | `Error` | Blocks (`status: fail`, exit code 1) |

Modules **in** cycles cannot be ranked. They receive an informational
`layer_unranked` finding ("cycle prevents layering") instead of layer violations.

**Corrections by name:** a declared `[[layers]]` entry overrides the inferred
entry with the same name (`contains`, `may_depend_on`); additional declared
entries are added. `derive_layers = false` (top-level key)
disables layer inference entirely, leaving only explicit configuration.

**Example — deviations only:**

```toml
derive_layers = true        # undeclared layers are inferred

[[layers]]
name = "core"               # inferred as "layer-0"; declared ⇒ violations have severity Error
contains = ["core/**", "shared/**"]
may_depend_on = []

[rules]
deny_cycles = "module"
max_scc_size = 1
```

**Example — file generated by `svelo init`:**

```toml
derive_layers = true

[project]                   # derived from manifests and extension statistics
source_roots = ["src"]
exclude = ["**/tests/**", "**/*.spec.*", "**/generated/**"]   # default
languages = ["ts"]          # derived

[modules]
depth = 2                   # derived, targeting 10–100 visible nodes

[[layers]]                  # derived from dependency ranking and name affinity
name = "domain"
contains = ["domain/**"]
may_depend_on = []          # bottom layer, no outgoing edges

[[layers]]
name = "application"
contains = ["app/**"]
may_depend_on = ["domain"]

[[layers]]
name = "interface"
contains = ["api/**", "cli/**"]
may_depend_on = ["domain", "application"]

[rules]
deny_cycles = "module"      # intent (default)
max_scc_size = 1            # intent (default)
baseline = ".svelo/baseline.json"  # relative, no `..`/symlinks; `baseline write` only below .svelo
# max_acd = 3.42                  # measured: 3.42; suggested gate from init (0 = off)
# max_instability_core = 0.05     # measured core instability; suggested gate (0 = off)

[store]                     # default
db = ".svelo/graph.db"
sync_on_check = false

[arc42]                     # default; diagrams of arc42.md (ADR 0006)
diagram_format = "mermaid"  # mermaid | plantuml
hidden_diagrams = []        # catalogue ids left out: building-blocks, runtime-calls,
                            # runtime-services, deployment-<file>, cycles
shown_diagrams = []         # package map levels put in: <map>@<package>,
                            # e.g. building-blocks@app/core

[licenses]                  # default: no policy (ADR 0016)
allow = []                  # SPDX ids; non-empty = every other licence violates
deny = []                   # SPDX ids that always violate
unknown = "allow"           # "deny": no stated licence violates
```

`svelo init` writes the inferred values and measured thresholds as
commented-out suggestions.

---

## 12. Safeguards for Svelo's architecture

1. **Cargo metadata allowlist:** `scripts/checks/check_architecture.py` checks the twenty-five workspace crates and every manifest dependency against Section 3.2, including build, dev, optional and target-specific entries. Seventy-six edges are currently allowed and present (including eleven dev-only edges to `svelo-test-support`). Cargo alone does not prevent forbidden acyclic layer edges.
2. **Dependency sink:** shared types live in `svelo-core`. L1 crates (`extract`, `analysis`, `report`, `store`) have no dependencies on one another; a type needed by several L1 crates belongs in `svelo-core`.
3. **CI source scan:** `svelo check .` additionally runs with Svelo's own `svelo.toml`. It resolves imports between the workspace crates, but only those used in scanned non-test source; the manifest allowlist also covers declared build, dev, optional and target-specific dependencies, so the scan does not replace it.

---

## 13. Testing strategy and CI

- **Unit tests** in every crate.
- **Fixtures:** test projects under `fixtures/`, including `ts-cyclic/` (cycles), `py-layers/` (layer violation), `rs-clean/` (no findings), `java-packages/`, `cs-namespaces/`, `php-psr4/`.
- **Golden-file tests:** `crates/svelo-cli/tests/goldens.rs` compares JSON output for the fixtures with `crates/svelo-cli/tests/goldens/*.json`.
- **CLI integration tests:** `assert_cmd` in `crates/svelo-cli/tests/` checks exit codes and output.
- **CI (GitHub Actions):** reproducible slim/DB checks, real CLI/MCP transport tests, architecture allowlist, source scan and weekly dependency checks. Commands: [ci.yml](.github/workflows/ci.yml); advisory decisions: [SECURITY.md](SECURITY.md).

---

## 14. Technology decisions

| Decision | Alternative | Rationale |
| --- | --- | --- |
| Rust | Go, Zig | One static binary without GC; `petgraph`, `ignore`, `clap` and `rmcp` are available |
| Line-based scanners | tree-sitter | No grammar dependency per language; tree-sitter can be added later behind the `Extractor` trait |
| `petgraph` rather than a custom SCC algorithm | Custom implementation | Tested implementation; own code is limited to the `Graph` ↔ `petgraph` mapping |
| Synchronous core, async only in MCP | Async throughout | Domain logic without async; `tokio` only in the MCP crate |
| One binary with `mcp` subcommand | Two binaries | One release artifact per variant |
| Cycle **sampling** | Full Johnson enumeration | Bounded response size and runtime |
| Embedded graph DB (LadybugDB) as a mirror | Server-based graph database, CozoDB | No daemon, one file, openCypher, explorer/G.V() visualization. Trait, feature flag and pinned version decouple from the archived Kuzu project |
| In-memory analysis (`petgraph`), DB for exploration | All computation in DB | SCC and metrics are O(V+E) in memory without I/O; the DB serves ad hoc queries and visualization |
| Stateless zoom: clients send `expanded` | Per-client server sessions | MCP server without session state; the desktop app keeps its own zoom state |
| Containment hierarchy, views as aggregated graphs | Separate graph per level | One data model; every zoom level is a `Graph`, analyses and formatters have no level-specific code |
| Config inference and promotion (`declared ⇐ derived ⇐ default`) | Fully manual configuration or inference alone | Inference alone produces no violation on its own graph. Severity by provenance (derived ⇒ Info, declared ⇒ Error) allows runs without configuration and CI gates from declared rules |
| Shared SimOps JSON contract (desktop export, CLI `--ops`, MCP `simulate`) | UI that writes source directly, or CLI-only simulation | One format for desktop, CLI and MCP; Svelo does not write source code |

---

## 15. Feature set

Svelo combines dependency analysis, architecture rules and simulation through
the CLI, MCP and desktop app. Analysis limits are in [README.md](README.md).

| Feature | Implementation | Status |
| --- | --- | --- |
| Cycle detection and breakup suggestions | SCC, cycle sampling, cut scoring with explanations | Implemented |
| Architecture rules (layers, components) | `svelo.toml` layer rules and layer **inference** with promotion (Section 11) | Implemented |
| Basic metrics (Martin: Ca/Ce/instability) | Incoming/outgoing coupling and instability from the dependency graph | Implemented |
| Hierarchical drill-down / zoom | Containment tree and views (Section 5.2): `graph_expand`, `--expand`, desktop double-click zoom | Implemented |
| Cycle visualization | Desktop cycle views, DSM markers, terminal diagrams, Mermaid/DOT export | Implemented |
| Dependency structure matrix (DSM) | `svelo dsm`, MCP `dsm`, desktop Matrix tab | Implemented |
| Lakos metrics (ACD/CCD/NCCD) | Section 7, at every zoom level | Implemented |
| Virtual refactoring (simulation) | `svelo simulate` / MCP `simulate`: move/cut/merge, findings delta | Implemented |
| Trends / history | `snapshot`/`trend` and graph DB time series | Implemented |
| Quality gates | `[rules]` thresholds (`max_scc_size`, `max_acd`, …) and exit code | Implemented |
| Graph queries | openCypher through `graph_query`/`db query` | Implemented (`db` feature) |
| Symbol-level analysis and quality metrics | Java/C#/TypeScript/JavaScript/Go compiler helpers; scope and measurement rules in [Languages and metrics](site/docs/languages.html#source-metrics) | Implemented; measurement coverage is reported |
| Duplicate detection | [CPD XML import](site/docs/languages.html#imported) or the opt-in built-in token scanner (`svelo-extract::clones`: rolling hash over lexer tokens, Type 1 and optionally Type 2), both with locations, source freshness and review findings in the same snapshot, marked by `producer` | Implemented |
| Review metrics | Analysis payload `review_kpis` block: propagation cost, SDP, zones, tangledness, hub Gini, layer drift, debt density, API surface, leaks, risk gaps and health; definitions and limits below | Implemented; measurement limits below |
| Decision register | `svelo review-decision` / MCP `review_decisions`; `.svelo/reviews.json`, atomic upsert by ID (format below) | Implemented |
| PR comment | `svelo review --format pr-comment --base <ref>` / MCP `pr_comment`; format below | Implemented |
| Evaluation against an expert assessment | `svelo evaluate` / MCP `evaluation`: recall and precision against `.svelo/assessment.toml`, written by a human expert; format, matching rule and metrics in [ADR 0005](docs/adr/0005-evaluation-against-expert-assessment.md) | Implemented; no assessments shipped |
| Native desktop app | `svelo-desktop` (Slint) on the engine API; decision and scope in [ADR 0002](docs/adr/0002-native-desktop-ui.md) | Prototype |
| Quality goal assessment | `[[architecture.goals]]` with optional ISO/IEC 25010 `attribute`, `scope` globs and `scenario`; `svelo-analysis/src/goals.rs` links findings, review KPIs and saved evidence to goals by a fixed mapping; shown in `architecture_context`, `svelo doc` and arc42 chapters 1 and 10 ([ADR 0003](docs/adr/0003-quality-goal-assessment.md)) | Implemented |
| IDE plugins | Not planned; desktop app, DB explorer UI and G.V() instead | — |

### Review metrics and their limits

All values originate in pure `svelo-analysis` computations and
`svelo-extract` scanners; the engine aggregates them in
`svelo-engine/src/kpi_payload.rs`. Everywhere, `null` means "not measured",
never "clean" or zero.

- **Propagation cost** (`pc.rs`): for each cyclic SCC, its members plus all nodes reachable through original edges, divided by the view's node count. An acyclic view returns no entries: this records the state, not a measurement of 0. Edges to unknown node IDs are omitted. This measures static import reachability, not runtime behavior.
- **SDP violations** (`sdp.rs`): an edge A → B in the configured `[modules].depth` view where `I(B) > I(A)`, with `I = Fan-out / (Fan-in + Fan-out)` computed in `f32`. Missing endpoint metrics cause the edge to be skipped, never guessed. Equal instability is not a violation.
- **A/I zones** (`zones.rs`): classify by `D′ = |A + I − 1|` outside the ±1/3 corridor; `A + I < 1` is the Zone of Pain, `A + I > 1` the Zone of Uselessness. `A` requires compiler evidence. Boundaries without abstractness measurements remain `unmeasured`. The pipeline runs no compiler, so the cached KPI block keeps `zones` at `None`. The desktop app fills it from the node-scope abstraction metrics of the performance analysis (Java and C#, Rust from syntax declarations; Rust impl blocks and function groups are no types); SCC metrics are not counted again. Without a single measurable boundary it stays `None` and the panel displays "not measured". The text report (`svelo scan`, `svelo check`) and the MCP `review_kpis` tool read the cached block and report zones as not measured unless asked otherwise: `--measure-zones` on `scan`/`check` and `measure_zones=true` on `review_kpis` run the same call and performance analysis (`svelo_engine::measure_review_zones`) and fill `zones` before output. The opt-in exists because the compiler helpers are slow; it does not change the rule that zones stay `None` without a measurable Java, C# or Rust boundary.
- **Tangledness** (`tangles.rs`): proportion of view nodes belonging to a cyclic SCC with more than one member.
- **Hub Gini** (`tangles.rs`): Gini coefficient of fan-in distribution plus the edge share of the five largest hubs (`top_share`). Without total reference counts in the graph, edge load is a sample lower bound and labeled accordingly.
- **Layer drift** (`layer_drift.rs`): deviation of inferred rankings from declared layers. Without declared layers, the value stays `None`; inferred layers do not establish a drift finding.
- **Debt density** (`debt.rs`): TODO/FIXME/HACK/XXX markers in comments per thousand lines. This uses a documented line heuristic, not a parser: a marker inside a string literal can match when the line opens a comment token. At 0 lines, `per_kloc` remains `null`.
- **Health index** (`health.rs`): weighted mean of normalized parts (`tangledness`, `hubs`, `sdp`, optionally `coverage`), score 0–100, green from 80 and yellow from 50. Weights come from `[review] health_weights`, with 1.0 for unconfigured parts. Parts without evidence are excluded; if no part has a positive finite weight, the score stays `None`. Trends require a previous snapshot.

The **decision register** is `.svelo/reviews.json`, formatted as
`ReviewRegister { version, decisions[] }`. Entries contain `id` (default: finding
ID), `finding_ref`, `decision` (`fix`/`defer`/`accept-risk`), `adr_link`, `note`,
`author` (CLI: `cli`, MCP: `mcp`) and ISO-8601 UTC `ts`. Recording the same ID again
replaces its entry (upsert by ID). Only the engine writes it
(`svelo-engine/src/review_register.rs`): serialize to a temporary file in the
same directory, then rename. A crash leaves no partially written register, and a
rejected input never reaches the writer. `accept-risk` without an ADR link triggers
the `[review]` gate `adr_required_on_accept_risk` (CLI: exit 2, MCP: Invalid Params).

`svelo review --decisions FILE` uses the same register. Its entries are bound
to a review finding: `id` and `finding_ref` are the finding's SHA-256 ID, plus
`finding_fingerprint`, optional `expires_on` (inclusive UTC day, required for
`accept-risk`) and `links`. A changed fingerprint reopens the finding; `fix` shows
as planned, `defer` as deferred. The import file is a decision document
(`schema_version` 2, `review_revision`, `decision_revision`, `decisions[]`); it
replaces the review-bound entries and keeps entries recorded with
`review-decision` or MCP. Older versions kept review decisions in
`.svelo/review-decisions.json`: reads merge that file, and the next register
write moves its entries into `reviews.json` and deletes it. One engine function
builds the document (`review_decision_document`): `svelo review-decision
export [--out FILE]` prints it for a review generated now, and the desktop app
(View → Review decisions…) records it through the same import or exports it.

The **PR comment** (`svelo-report/src/pr_comment.rs`) renders fixed sections:
`## Architektur-Review`, `### Zusammenfassung` (deltas for prioritized findings, cyclic
nodes, largest SCC, ACD and NCCD), `### Neue Befunde seit base`,
`### Behoben seit base` and `### Akzeptierte Risiken` (only `accept-risk` decisions,
sorted by finding ID, with `[ADR](…)` or `(kein ADR-Link)`). A finding is a report
entry with High or Medium priority, keyed by node name. The report has no
per-finding line numbers, so none are invented. All lists are sorted; repeated
runs produce identical Markdown.

The desktop's Start tab shows the KPI cards, the A/I zones and the health
history from the review KPI block and the snapshots. Without a KPI block (for
example, an older graph predating the KPI pipeline) or snapshot history, panels
display "not measured" rather than 0. Decisions are written through the engine's
atomic register (CLI, MCP, or the desktop's View → Review decisions… dialog).

---
