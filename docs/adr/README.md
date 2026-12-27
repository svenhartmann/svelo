# Architecture decision records

Each record states one decision, its context and its consequences. Records are
not rewritten after the fact; a later change is noted here or in a new record.

## Reading older records

- **Product name.** Svelo was called ArchGuard up to version 0.4. Records written
  before the rename use the old names: `archguard` for the binary,
  `archguard-*` for crates, `.archguard/archguard.toml` and `ARCHGUARD_*`
  variables. Today these are `svelo`, `svelo-*`, `.svelo/svelo.toml` and
  `SVELO_*`. Svelo still reads the old configuration path and variables as a
  fallback.
- **ADR 0001** (load scenarios) exists only on the unmerged branch
  `sim/load-scenarios-next`; the `load` command is not part of the main build.
- **ADR 0031** sets `full` as the default MCP profile. The default has since
  changed to `compact`; `svelo mcp --help` shows the current value.

## Index

| ADR | Decision |
| --- | --- |
| [0002](0002-native-desktop-ui.md) | Native desktop UI with Slint |
| [0003](0003-quality-goal-assessment.md) | Quality goals linked to evidence |
| [0004](0004-runtime-probes.md) | Runtime probes for .NET and Java |
| [0005](0005-evaluation-against-expert-assessment.md) | Evaluation against an expert assessment |
| [0006](0006-arc42-diagram-catalogue.md) | arc42 diagram catalogue |
| [0007](0007-compiler-sandbox.md) | Confined project compiler tooling |
| [0008](0008-arc42-document-language.md) | arc42 document language |
| [0009](0009-desktop-ui-crate.md) | Generated Slint code in its own crate; engine stays one crate |
| [0010](0010-monorepo-node-names.md) | Declared packages hang under their project directory |
| [0011](0011-desktop-simulation.md) | Simulation, cycle repair and scenarios in the desktop app |
| [0012](0012-datastore-tables.md) | Datastore tables from the services' own source |
| [0013](0013-structurizr-and-asciidoc-export.md) | Structurizr, AsciiDoc and Word export |
| [0014](0014-graphql-contracts.md) | GraphQL schemas as contracts and service-connection evidence |
| [0015](0015-terraform-deployment-evidence.md) | Terraform as static deployment evidence |
| [0016](0016-sbom-and-licence-policy.md) | SBOM and licence policy from local lockfiles |
| [0017](0017-c-cpp-support.md) | C and C++ with ArchGuard's token scanner |
| [0018](0018-swift-support.md) | Swift support with ArchGuard's own token scanner |
| [0019](0019-ruby-support.md) | Ruby support with ArchGuard's own token scanner |
| [0020](0020-scala-support.md) | Scala support with ArchGuard's token scanner |
| [0021](0021-ui-flow-and-permission-simulator.md) | UI flow and permission simulator |
| [0022](0022-domain-view.md) | Domain view read from code |
| [0023](0023-elasticsearch-artifacts.md) | Elasticsearch artifacts and the index map |
| [0024](0024-project-sets.md) | Project sets |
| [0025](0025-search-crate.md) | The crate archguard-search |
| [0026](0026-engine-domain-crates.md) | Extract `archguard-services` and `archguard-semantic` from `archguard-engine` |
| [0027](0027-data-contracts-and-semantic-models.md) | Data contracts (ODCS) and semantic models (Apache Ossie) |
| [0028](0028-cross-layer-impact-analysis.md) | Cross-layer impact analysis (`archguard impact`) |
| [0029](0029-architecture-history-and-blame.md) | Architecture history, retroactive sampling, and Git blame for findings |
| [0030](0030-interactive-html-report.md) | Interactive self-contained HTML report (`archguard report --format html`) |
| [0031](0031-agent-workflows-and-compact-mcp.md) | Agent workflows — compact MCP profile, executable refactoring briefs and `archguard agent init` |
| [0032](0032-polyglot-fitness-functions-and-rule-packs.md) | Polyglot fitness functions (custom rules) and built-in rule packs |
| [0033](0033-trust-boundaries-and-pii-lineage.md) | Trust boundaries and PII data-lineage overlay |
| [0034](0034-bounded-context-clustering.md) | Monolith decomposition and Conway's-Law clustering (bounded-context proposals) |
| [0035](0035-deep-analysis-and-graph-constraints.md) | Deep static analysis and declarative graph constraints |
| [0036](0036-hub-gini-degree-calibration.md) | Calibrate `hub_gini` to unweighted module-edge fan-in degree |
| [0037](0037-mcp-module-in-cli.md) | Integrate `svelo-mcp` as the `mcp` module in `svelo-cli` |
