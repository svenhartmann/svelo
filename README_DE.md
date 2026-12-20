<p align="center">
  <img src="site/assets/favicon.svg" width="72" height="72" alt="Svelo-Logo">
</p>

<h1 align="center">Svelo</h1>

<p align="center">
  <strong>Lokale, deterministische Architekturanalyse für Code, Services und Coding-Agents.</strong>
</p>

<p align="center">
  <a href="https://github.com/svenhartmann/svelo/actions/workflows/ci.yml"><img src="https://github.com/svenhartmann/svelo/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/svenhartmann/svelo/releases/latest"><img src="https://img.shields.io/github/v/release/svenhartmann/svelo?label=release" alt="Aktuelles Release"></a>
  <a href="#lizenz"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="Lizenz: MIT OR Apache-2.0"></a>
  <a href="https://svenhartmann.github.io/svelo/de/"><img src="https://img.shields.io/badge/docs-website-245bdb" alt="Website und Doku"></a>
</p>

<p align="center">
  <a href="https://svenhartmann.github.io/svelo/de/">Website</a> ·
  <a href="https://svenhartmann.github.io/svelo/de/docs/index.html">Doku</a> ·
  <a href="examples/README_DE.md">Beispiele</a> ·
  <a href="README.md">English</a>
</p>

![Svelo World View mit Paketabhängigkeiten und Zyklen](site/assets/world.png)

Svelo liest Abhängigkeitsgraphen, Zyklen, Kopplungsmetriken, Service- und Datastore-Topologien, UI-Flows und arc42-Dokumentation direkt aus dem Repository. Es braucht keinen Projekt-Build und keine Konfiguration für den Start, unterstützt 12 Sprachen und läuft vollständig auf dem eigenen Rechner.

## Highlights

- **Abhängigkeitsgraph ohne Build.** Importe, Enthaltensein, Zyklusgruppen (SCCs) und abgeleitete Schichten kommen aus dem Quellbaum. `.svelo/svelo.toml` braucht es erst für CI-Regeln.
- **CI-Gate mit Baselines.** `svelo check --baseline` schlägt nur bei neuen Befunden fehl und schreibt SARIF für GitHub Code Scanning.
- **Kontext für Coding-Agents.** Ein lokaler stdio-MCP-Server liefert Claude Code, Cursor und Codex begrenzte, seitenweise Antworten statt roher Graphen.
- **Services und Daten.** Compose, Kubernetes, Terraform, gRPC, Events, Datenbanken und Elasticsearch-Mappings in einer Topologie, Konfiguration getrennt von beobachteten Traces.
- **Belege bis zur Zeile.** Jede Kante trägt Datei und Zeile. Fehlende Belege erscheinen als Lücke, nie als Null.
- **Desktop-App.** 13 Sichten auf ein Modell, darunter World View, Graph, Matrix (DSM), Services, UI-Flows, Domänenmodell, Metriken und arc42-Kapitel.

| Abhängigkeitsgraph | Service-Topologie |
| --- | --- |
| ![Svelo-Abhängigkeitsgraph](site/assets/graph.png) | ![Svelo-Service-Sicht auf Microsoft eShop](site/assets/eshop-services.png) |
| **Dependency Structure Matrix** | **arc42-Dokumentation** |
| ![Svelo Dependency Structure Matrix](site/assets/matrix.png) | ![Svelo arc42-Bausteinsicht](site/assets/arc42.png) |

## Installation

Installiert die CLI (`svelo`) und die Desktop-App (`Svelo.app`, AppImage oder `svelo-desktop.exe`).

**macOS / Linux / Git Bash**

```sh
curl -fsSL https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.ps1 | iex
```

Aktualisieren mit `svelo update`. Aus dem Quellcode bauen: `cargo install --path crates/svelo-cli --locked`.

## Schnellstart

```sh
open ~/Applications/Svelo.app          # macOS Desktop-App (Linux/Windows: svelo-desktop .)
svelo check .                          # Zyklen, Schichtregeln und CI-Gates
svelo review . --base main             # Architektur-Delta gegen einen Branch
svelo init .                           # optional: .svelo/svelo.toml anlegen
```

`svelo --help` zeigt alle Befehle, zum Beispiel `cycles`, `hotspots`, `services`, `ui-flow`, `domain`, `simulate`, `doc`, `sbom` und `contracts`.

## Mit Coding-Agents nutzen

Svelo schreibt die Client-Einrichtung selbst:

```sh
svelo agent init --target claude .     # auch: cursor, codex, generic
```

Oder den MCP-Server von Hand eintragen:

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

## Dokumentation

| Thema | Wo |
| --- | --- |
| Anleitungen und Referenz | [Website-Doku](https://svenhartmann.github.io/svelo/de/docs/index.html) |
| Architektur und Konfiguration | [ARCHITECTURE_DE.md](ARCHITECTURE_DE.md) ([English](ARCHITECTURE.md)) |
| Nachvollziehbare Beispielanalysen | [examples/](examples/README_DE.md) |
| GitHub Action (SARIF und PR-Kommentar) | [action.yml](action.yml) |
| Entwurfsentscheidungen | [ADRs](docs/adr/README.md) |
| Releases und Verifikation | [RELEASES.md](RELEASES.md) |
| Sicherheitsrichtlinie | [SECURITY.md](SECURITY.md) |

Umstieg von ArchGuard? Svelo liest `.archguard/archguard.toml` und `ARCHGUARD_*`-Variablen vorübergehend weiterhin als Fallback.

## Lizenz

Lizenziert unter [MIT](LICENSE-MIT) ODER [Apache-2.0](LICENSE-APACHE).
