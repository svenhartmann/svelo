# Svelo

[English](README.md)

**Lokale, deterministische Architekturanalyse für Code, Services und Coding-Agents.**

Svelo extrahiert Abhängigkeitsgraphen, Zyklen, Kopplungsmetriken, Service-/Datastore-Topologien, UI-Flows und lebende arc42-Doku direkt aus dem Repository über 12 Sprachen — ohne Konfiguration, ohne Projekt-Build, 100 % lokal, MIT / Apache-2.0.

![Svelo World View mit Paketabhängigkeiten und Zyklen](site/assets/world.png)

## Installation

Installiert die CLI (`svelo`) und die native Desktop-App (`Svelo.app`, AppImage oder `svelo-desktop.exe`):

**macOS / Linux / Git Bash:**
```sh
curl -fsSL https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.ps1 | iex
```

Updates jederzeit per `svelo update`. Aus dem Quellcode bauen: `cargo install --path crates/svelo-cli --locked`.

## Schnellstart

```sh
open ~/Applications/Svelo.app          # macOS Desktop-App (Linux/Windows: svelo-desktop .)
svelo check .                          # Zyklen, Schichtregeln & CI-Gates prüfen
svelo review . --base main             # Architektur-Delta gegen einen Branch
svelo init .                           # optional: .svelo/svelo.toml anlegen
```

Alle Befehle zeigt `svelo --help` (`cycles`, `hotspots`, `services`, `ui-flow`, `domain`, `simulate`, `doc`, `sbom`, `contracts`).

## MCP-Server

Versorgt Claude Code, Cursor oder Codex mit begrenztem Architekturkontext über lokales stdio-MCP:

```json
{
  "mcpServers": {
    "svelo": {
      "command": "svelo",
      "args": ["mcp", "--root", "/absoluter/pfad/zum/projekt"]
    }
  }
}
```

Der Server startet mit dem Profil `compact`: zehn lesende Tools entlang einer Änderung (`preflight`, `change_context`, `validate_plan`, `inspect`, `check`, `compare` und weitere). Für alle Tools, auch UI-Flow-, Domänen- und Laufzeitsichten, ergänze `"--profile", "full"` in `args`. Details: [MCP-Anleitung](site/de/docs/mcp.html#profiles).

## Dokumentation & Lizenz

- [Architektur- & Konfigurationsreferenz](ARCHITECTURE_DE.md) ([English](ARCHITECTURE.md))
- [GitHub Action (SARIF + PR-Kommentar)](action.yml) · [Beispiele](examples/README_DE.md) · [ADRs](docs/adr/)
- [Releases & Verifikation](RELEASES.md) · [Sicherheitsrichtlinie](SECURITY.md)

*(Umstieg von ArchGuard? Svelo liest bestehende `.archguard/archguard.toml`-Dateien und `ARCHGUARD_*`-Variablen vorübergehend weiterhin als Fallback.)*

Lizenziert unter [MIT](LICENSE-MIT) ODER [Apache-2.0](LICENSE-APACHE).
