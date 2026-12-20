<p align="center">
  <img src="site/assets/favicon.svg" width="72" height="72" alt="Svelo logo">
</p>

<h1 align="center">Svelo</h1>

<p align="center">
  <strong>Local, deterministic architecture analysis for code, services, and coding agents.</strong>
</p>

<p align="center">
  <a href="https://github.com/svenhartmann/svelo/actions/workflows/ci.yml"><img src="https://github.com/svenhartmann/svelo/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/svenhartmann/svelo/releases/latest"><img src="https://img.shields.io/github/v/release/svenhartmann/svelo?label=release" alt="Latest release"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
  <a href="https://svenhartmann.github.io/svelo/"><img src="https://img.shields.io/badge/docs-website-245bdb" alt="Website and docs"></a>
</p>

<p align="center">
  <a href="https://svenhartmann.github.io/svelo/">Website</a> ·
  <a href="https://svenhartmann.github.io/svelo/docs/index.html">Docs</a> ·
  <a href="examples/README.md">Examples</a> ·
  <a href="README_DE.md">Deutsch</a>
</p>

![Svelo World View showing package dependencies and cycles](site/assets/world.png)

Svelo reads dependency graphs, cycles, coupling metrics, service and datastore topologies, UI flows, and arc42 documentation straight from your repository. It needs no project build and no config to start, supports 12 languages, and runs entirely on your machine.

## Highlights

- **Dependency graph without a build.** Imports, containment, cycle groups (SCCs), and inferred layers come from the source tree. Add `.svelo/svelo.toml` only when you want CI rules.
- **CI gate with baselines.** `svelo check --baseline` fails only on new findings and writes SARIF for GitHub Code Scanning.
- **Context for coding agents.** A local stdio MCP server gives Claude Code, Cursor, and Codex bounded, paginated answers instead of raw graphs.
- **Services and data.** Compose, Kubernetes, Terraform, gRPC, events, databases, and Elasticsearch mappings in one topology, with configuration kept apart from observed traces.
- **Evidence down to the line.** Every edge carries its file and line. Missing evidence is reported as a gap, never as a zero.
- **Desktop app.** 13 views on one model, among them World View, graph, matrix (DSM), services, UI flows, domain model, metrics, and arc42 chapters.

| Dependency graph | Service topology |
| --- | --- |
| ![Svelo dependency graph](site/assets/graph.png) | ![Svelo service view of Microsoft eShop](site/assets/eshop-services.png) |
| **Dependency structure matrix** | **arc42 documentation** |
| ![Svelo dependency structure matrix](site/assets/matrix.png) | ![Svelo arc42 building block view](site/assets/arc42.png) |

## Install

Installs the CLI (`svelo`) and the desktop app (`Svelo.app`, AppImage, or `svelo-desktop.exe`).

**macOS / Linux / Git Bash**

```sh
curl -fsSL https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.ps1 | iex
```

Update with `svelo update`. To build from source: `cargo install --path crates/svelo-cli --locked`.

## Quickstart

```sh
open ~/Applications/Svelo.app          # macOS desktop app (Linux/Windows: svelo-desktop .)
svelo check .                          # cycles, layer rules and CI gates
svelo review . --base main             # architecture delta against a branch
svelo init .                           # optional: write .svelo/svelo.toml
```

`svelo --help` lists all commands, for example `cycles`, `hotspots`, `services`, `ui-flow`, `domain`, `simulate`, `doc`, `sbom`, and `contracts`.

## Use with coding agents

Let Svelo write the client setup:

```sh
svelo agent init --target claude .     # also: cursor, codex, generic
```

Or register the MCP server yourself:

```json
{
  "mcpServers": {
    "svelo": {
      "command": "svelo",
      "args": ["mcp", "--root", "/absolute/path/to/project"]
    }
  }
}
```

The server starts with the `compact` profile: ten read-only tools that follow a change (`preflight`, `change_context`, `validate_plan`, `inspect`, `check`, `compare`, and others). Add `"--profile", "full"` to `args` for all tools, including UI-flow, domain, and runtime views. Details: [MCP guide](site/docs/mcp.html#profiles).

## Documentation

| Topic | Where |
| --- | --- |
| Guides and reference | [Website docs](https://svenhartmann.github.io/svelo/docs/index.html) |
| Architecture and configuration | [ARCHITECTURE.md](ARCHITECTURE.md) ([Deutsch](ARCHITECTURE_DE.md)) |
| Reproducible example analyses | [examples/](examples/README.md) |
| GitHub Action (SARIF and PR comment) | [action.yml](action.yml) |
| Design decisions | [ADRs](docs/adr/README.md) |
| Releases and verification | [RELEASES.md](RELEASES.md) |
| Security policy | [SECURITY.md](SECURITY.md) |

Migrating from ArchGuard? Svelo still reads `.archguard/archguard.toml` and `ARCHGUARD_*` variables as a transitional fallback.

## License

Licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE).
