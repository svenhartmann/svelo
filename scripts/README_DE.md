# Entwicklungsskripte

Diese Werkzeuge unterstützen Entwicklung und Release-Prüfungen. Für die normale Nutzung von CLI und Desktop-App sind sie nicht erforderlich. Befehle werden aus dem Repository-Hauptverzeichnis gestartet.

| Verzeichnis | Zweck |
| --- | --- |
| `integration/` | Integrationsprüfungen für CLI, MCP, Sprachanalyse und Beispiele. |
| `benchmarks/` | Kontext-Token-Messungen, Baseline-Erfassung, Testfälle und zugehörige Tests. |
| `checks/` | Prüfungen der Repository-Architektur samt Tests. |
| `hooks/` | Git-Pre-Commit-Hook, der `svelo check` und eine Kompaktheits-Ratsche für Methoden und Klassen auf den gestagten Dateien ausführt, samt Test. |
| `release/` | Paketierung, Verifikation, Smoke-Tests, Malware-Scans und Berichte samt Tests. |

## Häufige Befehle

```sh
python3 scripts/checks/check_architecture.py
node scripts/integration/test_service_shop.js target/debug/svelo
python3 scripts/integration/smoke_cli.py target/debug/svelo --db
```

Python-Unit-Tests getrennt nach Verzeichnis starten, damit jede Suite ihre benachbarten Hilfsmodule importieren kann:

```sh
for suite in checks release benchmarks; do
  python3 -m unittest discover -s "scripts/$suite" -p 'test_*.py' || exit 1
done
python3 -m unittest discover -s scripts/integration -p test_jellyfin_example_import.py
```

Sprach- und Live-Integrationstests benötigen teilweise eine gebaute CLI oder Sprach-SDKs; die Aufrufbeschreibung steht am Anfang des jeweiligen Skripts. Nicht alle Skripte pauschal ausführen: Einige erfassen Baselines, bauen Archive oder benötigen externe Werkzeuge.

## Pre-Commit-Hook

`scripts/hooks/pre-commit` führt das CI-Gate `svelo check` auf den gestagten Dateien aus: Zyklen, Schichtregeln und die `[review]`-Obergrenzen aus [`.svelo/svelo.toml`](../.svelo/svelo.toml). Nicht gestagte Änderungen bleiben unberücksichtigt. Verwendet wird `$SVELO_BIN`, sonst `target/release`, `target/debug`, zuletzt `svelo` im `PATH`.

Jede gestagte Markdown-Datei mit generierten `svelo:arc42`-Blöcken muss noch zum gestagten Code passen: Der Hook ruft `svelo doc --arc42 --check --out <datei>` auf und nennt die veralteten Kapitel. Zum Nacharbeiten `svelo doc --arc42 --out <datei>` ausführen, den Diff prüfen und stagen. Text außerhalb der generierten Blöcke bleibt erhalten. Messdaten unter `.svelo/`, die git nicht verfolgt (Traces, Coverage, …), kommen aus dem Arbeitsverzeichnis, so wie `svelo doc` sie sieht.

Danach läuft [`hooks/compact_metrics.py`](hooks/compact_metrics.py) und vergleicht Methoden- und Klassenmetriken von `HEAD` und dem gestagten Stand: Zeilen, zyklomatische und kognitive Komplexität, Verschachtelung, Parameter und Methoden pro Klasse. Neue Methoden und Klassen müssen unter den Grenzwerten oben in diesem Skript bleiben; bestehende Ausreißer dürfen bleiben oder schrumpfen, aber nicht wachsen.

```sh
git config core.hooksPath scripts/hooks
python3 scripts/hooks/test_pre_commit.py target/debug/svelo
```

`git commit --no-verify` überspringt den Hook.

Die Workflows in [`.github/workflows`](../.github/workflows/) definieren die CI-, Sicherheits- und Release-Aufrufe. Weitere Informationen stehen in der [Release-Dokumentation](../RELEASES.md) und der [Benchmark-Dokumentation](../examples/context-token-benchmark_DE.md).
