# Svelo

[Deutsch](README_DE.md)

**Local, deterministic architecture analysis for code, services, and coding agents.**

Svelo extracts dependency graphs, cycles, coupling metrics, service/datastore topologies, UI flows, and living arc42 docs directly from your repository across 12 languages — zero config, no project builds, 100% local, MIT / Apache-2.0.

![Svelo World View showing package dependencies and cycles](site/assets/world.png)

## Install

Installs both the CLI (`svelo`) and the native desktop app (`Svelo.app`, AppImage, or `svelo-desktop.exe`):

**macOS / Linux / Git Bash:**
```sh
curl -fsSL https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.ps1 | iex
```

Update anytime with `svelo update`. Build from source: `cargo install --path crates/svelo-cli --locked`.

## Quickstart

```sh
open ~/Applications/Svelo.app          # macOS desktop app (Linux/Windows: svelo-desktop .)
svelo check .                          # check cycles, layer rules & CI gates
svelo review . --base main             # architecture delta against a branch
svelo init .                           # optional: generate .svelo/svelo.toml
```

Run `svelo --help` for all commands (`cycles`, `hotspots`, `services`, `ui-flow`, `domain`, `simulate`, `doc`, `sbom`, `contracts`).

## MCP Server

Give Claude Code, Cursor, or Codex bounded architecture context over local stdio MCP:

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

The server starts with the `compact` profile: ten read-only tools that follow a change (`preflight`, `change_context`, `validate_plan`, `inspect`, `check`, `compare` and others). Add `"--profile", "full"` to `args` for all tools, including UI-flow, domain and runtime views. Details: [MCP guide](site/docs/mcp.html#profiles).

## Documentation & License

- [Architecture & Configuration Reference](ARCHITECTURE.md) ([Deutsch](ARCHITECTURE_DE.md))
- [GitHub Action (SARIF + PR comment)](action.yml) · [Examples](examples/README.md) · [ADRs](docs/adr/)
- [Releases & Verification](RELEASES.md) · [Security Policy](SECURITY.md)

*(Migrating from ArchGuard? Svelo still reads existing `.archguard/archguard.toml` files and `ARCHGUARD_*` variables as a transitional fallback.)*

Licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE).
