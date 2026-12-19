# Wie mein eigenes Architektur-Werkzeug mich beinahe zu einem schlechten Refactoring verleitet hätte

66 Modulkanten, keine Zyklen, ein SDP-Verstoß (`svelo-mcp/src` → `svelo-engine/src`). Daran hat sich in dieser Geschichte nichts geändert. Geändert haben sich das Messmodell und die Bewertungsfunktion von Svelo — und vorher hätte mich die alte Messung beinahe in einen Umbau geschickt, der zentrale Strukturkennzahlen verschlechtert hätte.

Ein gutes Architektur-Werkzeug erkennt nicht nur Probleme. Es verhindert auch, dass Entwickler wegen schiefer Metriken neue erzeugen. Dass hier am Ende eine Funktion von Svelo vor einer anderen Funktion desselben Werkzeugs geschützt hat, ist die ehrlichste Geschichte, die ich über Architektur-Metriken erzählen kann.

## Erst simulieren, bevor Crates zerschnitten werden

Svelo prüft Projekte über ein Regel-Gate (`svelo check .`) und eine aggregierte Kennzahl (`HealthIndex`). Mein eigener Workspace bestand das Gate problemlos, stand im `HealthIndex` aber bei **70,5 % („Mittel“)**. Das ist für sich genommen kein Widerspruch — ein bestandener Mindestcheck schließt strukturelle Schwächen nicht aus.

In der Zerlegung fiel sofort ein Teilwert auf: die Konzentration eingehender Abhängigkeiten (`0,871`), angeführt von `svelo-engine` und `svelo-core`. Der Reflex lag auf der Hand: *`svelo-engine` weiter aufteilen, um den größten Hub zu entlasten* (`svelo-core` ist bewusst ein schmaler Shared Kernel ohne eigene Workspace-Abhängigkeiten, siehe [ADR 0026](../adr/0026-engine-domain-crates.md)).

Hier lauert Goodharts Gesetz: **Sobald eine Kennzahl zum Ziel wird, verliert sie ihre Eignung als Kennzahl.** Ich war kurz davor, nicht die Architektur zu verbessern, sondern den Score. Statt sofort Crates umzubauen, habe ich den Ansatz vorher am Graphen simuliert.

Für diesen Artikel habe ich die sauber reproduzierbare Minimalvariante auf Commit `de5b7580` (`v0.4.1`) mit `svelo validate-plan` nachgestellt (der vollständige Befehl steht im Methodischen Anhang; in der ursprünglichen Voruntersuchung hatte ich zusätzlich eine direkte Umverdrahtung der Konsumenten geprüft, die bei +1,1 Pp Score-Effekt 93 Kanten erzeugt hätte). Die simulierte Variante führt eine zusätzliche Zwischenebene ein — einen Flow-Aggregator `svelo-flows`, der die neun Sprach-Flow-Crates bündelt — und lagert die Laufzeitauswertung in `svelo-runtime` aus, während `cli`, `desktop` und `mcp` weiter über `svelo-engine` laufen.

| Kennzahl | Ausgang (`de5b7580`) | Simulation (`flows` + `runtime`) |
| --- | ---: | ---: |
| Module / Modulkanten | 26 / 66 | 28 / 71 |
| Zyklen (`sccs`) | 0 | 0 |
| ACD (inkl. Ausgangsknoten) / `ACD ÷ N` | `5,81` / `22,3 %` | `6,21` / `22,2 %` |
| NCCD (Lakos, baumnormalisiert) | `1,475` | `1,541` |
| Fan-in-Gini / `top_share` (Kantengrad) | `0,585` / `63,6 %` | `0,591` / `63,4 %` |
| SDP-Verstöße | 1 | 4 |
| **Anteil SDP-verletzender Kanten** | **1,52 %** | **5,63 %** |

Zwei Dinge sprangen sofort ins Auge:

1. **Das ursprüngliche Ziel wurde gar nicht erreicht.** Die Hub-Konzentration sank nicht einmal leicht — der Fan-in-Gini stieg sogar minimal von `0,585` auf `0,591` (`top_share`: `63,6 % → 63,4 %`), weil `svelo-engine` dieselben eingehenden Abhängigkeiten behielt und die neuen Crates nur `fan_in = 1` bekamen. Auch die zusätzliche Kantenanzahl (`66 → 71`) allein ist noch kein Mangel, und `ACD ÷ N` blieb praktisch unverändert (`22,3 % → 22,2 %`), während Lakos' baumnormalisierte `NCCD` von `1,475` auf `1,541` anzog.
2. **Die Instabilität kippte — aus einem SDP-Verstoß wurden vier (`1,52 % → 5,63 %`).** Weil `svelo-engine` neun ausgehende `flow-*`-Kanten abgab, fiel seine Instabilität `I` von `0,86` auf `0,79`. Dadurch wurde `svelo-engine` rechnerisch *stabiler* als drei Crates, von denen es abhängt, und erzeugte drei neue Verstöße gegen das Stable Dependencies Principle:
   - `svelo-engine/src` (`I = 0,79`) → `svelo-flows/src` (`I = 0,92`) *(neu)*
   - `svelo-engine/src` (`I = 0,79`) → `svelo-semantic/src` (`I = 0,83`) *(neu)*
   - `svelo-engine/src` (`I = 0,79`) → `svelo-services/src` (`I = 0,83`) *(neu)*
   - `svelo-mcp/src` (`I = 0,50`) → `svelo-engine/src` (`I = 0,79`) *(bestehend)*

Die Simulation trennte damit wieder sauber zwischen „Score optimieren“ und „Architektur verbessern“: Sie stoppte den Umbau in Sekunden, bevor eine einzige Zeile verschoben war.

```mermaid
flowchart LR
    Start["HealthIndex 70,5 % (Stand 08165271)"]
    Start -->|"Hypothese: Flow-Aggregator + runtime"| Sim["svelo validate-plan"]
    Sim --> Stop["Gini 0,585 -> 0,591 | SDP 1,52 % -> 5,63 % | NCCD 1,475 -> 1,541 -> verworfen"]
    Start -->|"Stattdessen: Messmodell prüfen"| Bugs["Drei Probleme im Werkzeug"]
    Bugs --> B1["1. Roh-Importe & 1-Gini im Score"]
    Bugs --> B2["2. Top-10-Gaps statt Gesamt-Coverage"]
    Bugs --> B3["3. Rust-Sichtbarkeit & Zeilen-Matching bei Leaks"]
```

## Drei Probleme im Messmodell, die der echte Workspace freilegte

Erst als die Simulation die Refactoring-Hypothese widerlegte, ging der Blick ins Messmodell selbst. Drei konkrete Fehler bzw. Designschwächen traten dort zutage — alle drei waren in kleinen Test-Fixtures unauffällig geblieben.

### 1. Import-Menge statt Struktur — und ein schiefer Term im Score

Für die Konzentration eingehender Abhängigkeiten berechnet Svelo den **Gini-Koeffizienten der Fan-in-Verteilung** (intern `hub_gini`, in UI und Berichten jetzt als **Fan-in-Gini** bezeichnet). In `crates/svelo-analysis/src/tangles.rs` summierte die Berechnung aber nicht eindeutige **Modulkanten**, sondern `edge.weight()` — die rohe Anzahl der `use`-Zeilen.

Zwischen zwei topologisch gleichwertigen Modulkanten entstand so ein 359-faches Gewichtsgefälle:

- `svelo-desktop/src → svelo-engine/src`: **718** `use`-Referenzen
- `svelo-engine/src → svelo-flow-rust/src`: **2** `use`-Referenzen

Alle übrigen Modulkennzahlen (`metrics`, `instability`, `sdp_violations`) zählen eindeutige Modulkanten, nicht Import-Zeilen. Zusätzlich liefen vier `build.rs`-Skripte als eigene Laufzeitmodule mit `fan_in = 0` im Graphen mit (`30 → 26` Module nach Ausschluss im Messmodell). Mit eindeutigen Modulkanten sank der Fan-in-Gini auf `soft-arch` von **0,871 auf 0,585** (`top_share`: `92,1 % → 63,6 %`).

Danach zeigte sich das zweite, konzeptionelle Problem: Svelo rechnete den Wert als `hubs = 1.0 - gini` gleichgewichtet in den `HealthIndex` ein. Das setzt implizit `Gini = 0,0` als Ideal voraus. Ein einfacher zyklischer Ring (`a → b → c → a`) hat aber exakt `Gini = 0,0`, während eine geschichtete Architektur mit Einstiegspunkten (`fan_in = 0`) und stabilem Kern konstruktionsbedingt eine ungleiche Fan-in-Verteilung besitzt.

In den eigenen Regression-Fixtures zeigte sich das direkt:

- Im zyklischen Fixture `ts-cyclic` (**62 %** der Knoten in Zyklen, Fan-in-Gini `0,264`) hob der Term `1.0 - gini` den Score von **57,6 % auf 63,0 %** an.
- Umgekehrt zog derselbe Term zyklen- und SDP-freie geschichtete Projekte nach unten.
- Auch ein Schwellen-Bonus (`1,0` unterhalb einer festen Grenze) löste das Problem nicht: Im ungewichteten Mittel verwässerte eine zusätzliche `1,0`-Komponente echte Zyklen und hob `java-packages` und `php-psr4` (je 33 % Verflechtung) über 80 %.

Konsequenz ([ADR 0036](../adr/0036-hub-gini-degree-calibration.md)): Der **Fan-in-Gini** bleibt als eigene Diagnose- und Trend-Kennzahl sichtbar, fließt aber standardmäßig nicht mehr in den `HealthIndex` ein. Wer ihn über `[review.health_weights]` ausdrücklich zuschalten will, kann das weiter tun. (Die oft zitierte Größenordnung aus Vasa et al., ICSM 2009, stammt aus anderen Systemen und Granularitäten und ersetzt keine eigene Kalibrierung auf fremden Repositories.)

### 2. Coverage-Inversion: 91,5 % gemessene Zeilen ließen den Score fallen

Der deutlichste Bug tauchte erst im Zusammenspiel mit echten `cargo llvm-cov`-Daten über `svelo coverage . --report lcov.info` auf.

Für sechs gemessene Kern-Crates kamen **43.503 von 47.523 instrumentierten Zeilen** auf **91,5 %** Abdeckung. Trotzdem fiel der damalige `HealthIndex` beim Import von **80,0 % auf 61,4 %**.

Grund in `crates/svelo-engine/src/kpi_payload.rs`: Statt der gemessenen Gesamtabdeckung nutzte der `HealthIndex` den Schnitt der **zehn schlechtesten `risk_gaps`** — also gezielt der zehn am schwächsten abgedeckten Hotspot-Dateien (**5,6 %**). Der Fix stellt auf die gemessene Gesamtzeilenabdeckung (`covered_lines / total_lines`) um und behält die Top-10-`risk_gaps` als eigene Prioritätenliste bei.

### 3. Rust-`leaks`: von 2.488 auf 92 Meldungen

Svelo prüft `leaks` auf **Dateiebene** (`from_file` → `in_file`) als Zugriff auf nicht exportierte Symbole einer anderen Datei. Im eigenen Repository meldete die Analyse **2.488 Stellen** — zu viele für ein echtes Review. Die Untersuchung trennte dabei zwei Dinge:

```mermaid
flowchart LR
    Total["2.488 gemeldete Rust-Leaks (Commit 08165271)"]
    Total -->|"2.319"| Crate["pub(crate) / pub(super) im selben Crate"]
    Total -->|"77"| Bug["Private use-Imports & Zeilen-Matches (cli.config)"]
    Total -->|"92"| Rest["Verbleibende Prüfliste (Commit 31fa39f8)"]
    Crate --> Sem["Präzisierte Grenze: Crate-Grenze (Visibility::CrateInternal)"]
    Bug --> Fix["Bugfix: nur noch echte Rust-Pfadsegmente (::)"]
```

- **Echte Erkennungsfehler (77 Treffer):** Private `use`-Imports wurden fälschlich als deklarierte interne Symbole eingetragen, und ein reines Zeilen-Matching ließ `mod config` in einem Crate auf Feldzugriffe wie `cli.config` in einem anderen Crate anschlagen.
- **Präzisierte Granularität (2.319 Treffer):** `pub(crate)` und `pub(super)` waren zuvor wie dateiprivate Symbole (`Visibility::Internal`) behandelt worden. Mit `Visibility::CrateInternal` zieht Svelo die Kapselungsgrenze für `pub(crate)` jetzt an der **Crate-Grenze** — nicht zwischen Dateien desselben Crates. Das hat eine klare Grenze: Wer innerhalb eines Crates mehrere fachliche Untermodule streng kapseln will, ist durch `pub(crate)` nicht geschützt, und `pub(super)` ist feiner als `pub(crate)`. Die neue Definition grenzt die Prüfliste bewusst auf crate-übergreifende Zugriffe und echte dateiprivate Symbole ein.

## Was im Messmodell weiter offen bleibt

Die Änderungen an Messmodell und Formel haben den berechneten `HealthIndex` auf `soft-arch` nach oben verschoben — aber genau daran zeigen sich zwei offene Designfragen, die als eigener ADR-Kandidat im Produkt gelöst werden müssen:

1. **Ein fehlender Messwert darf den Score nicht verbessern.** Auf demselben Stand liefert der neue `HealthIndex` mit der LCOV-Messung aus sechs von 26 Crates **96,7 %**, ohne Coverage-Daten dagegen **99,2 %** (100 % Zyklenfreiheit und 98,5 % SDP-Konformität). Wer weniger misst, bekommt also die höhere Zahl — und eine Teil-Coverage aus sechs Crates wird genauso gewichtet wie eine Vollmessung. Messabdeckung und Datenlücken müssen im Modell eigenständig abgebildet werden, statt stillschweigend aus dem Durchschnitt zu fallen.
2. **Der Name verspricht mehr als die Formel misst.** Ohne Hub-Term fasst der Standard-Score im Kern Zyklenfreiheit, SDP-Konformität und optionale Testabdeckung zusammen. Ein riesiges, zyklenfreies God-Modul ohne SDP-Verstöße könnte ohne Coverage-Daten rechnerisch `100 %` erreichen. Zudem ersetzen acht eigene Regression-Fixtures keine unabhängige Validierung auf fremden Codebasen.

## Was aus dem Lauf bleibt

Für die Arbeit mit Architektur-Werkzeugen — ob Svelo oder ein anderes — bleiben drei konkrete Regeln:

1. **Vorab simulieren statt auf eine Ampel reagieren.** Die wichtigste Funktion im ganzen Ablauf war nicht die Bewertung, sondern `svelo validate-plan` / `simulate`: Hypothese prüfen, konkrete SDP-Kanten sehen, Umbau stoppen.
2. **Vom Sammelscore sofort in Einzelmetrik und Beleg springen.** Erst die konkrete Kante, Datei und Zeile zeigt, ob das Problem in der Architektur steckt oder im Messmodell.
3. **Werkzeuge mit echten Artefakten prüfen.** Der Coverage-Bug hatte grüne Unit-Tests — aufgefallen ist er erst mit einer echten `lcov.info`.

## Ausprobieren

```sh
svelo validate-plan . --add-node ... # geplanten Umbau vorab gegen Gates und KPIs prüfen
svelo report .                       # Einzel-KPIs, Gate-Befunde und Belegstellen
svelo coverage . --report lcov.info  # LCOV-Abdeckung einspielen
```

Svelo ist ein nicht-kommerzielles Open-Source-Projekt unter MIT OR Apache-2.0. Besonders hilfreich sind Rückmeldungen mit öffentlichen Repositories, bei denen eine Kennzahl etwas anderes behauptet als das eigene Architekturverständnis — genau so schärfe ich Messmodell und Validierung außerhalb meiner eigenen Fixtures.

---

### Methodischer Anhang

Status: redaktioneller Entwurf. Alle Messwerte stammen aus dem Svelo-Repository (`soft-arch`, Vergleich zwischen Commit `08165271`, Commit `31fa39f8` / Svelo `v0.4.1` Tag `de5b7580` und der Nachschärfung in [ADR 0036](../adr/0036-hub-gini-degree-calibration.md), noch nicht veröffentlicht). Scope: `crates/` (26 Module nach Ausschluss von `**/build.rs`, 66 Kanten). Lokale LCOV-Coverage wurde für sechs von 26 Crates gemessen (`svelo-core`, `svelo-extract`, `svelo-analysis`, `svelo-report`, `svelo-store`, `svelo-flow-common`; 195 Dateien, 47.523 instrumentierte Zeilen). Grundlagen: [ADR 0036](../adr/0036-hub-gini-degree-calibration.md) und [ADR 0026](../adr/0026-engine-domain-crates.md).

**Reproduzierbarer Simulationsbefehl** (ausgeführt auf Commit `de5b7580` / `v0.4.1`, Ausgabe: `ACD 5.808 -> 6.214`, `SCCs 0 -> 0`, `sdp_violations 1 -> 4`):

```sh
svelo validate-plan . --format json \
  --add-node svelo-flows/src:module \
  --add-node svelo-runtime/src:module \
  --add-edge svelo-engine/src,svelo-flows/src \
  --add-edge svelo-engine/src,svelo-runtime/src \
  --add-edge svelo-flows/src,svelo-flow-common/src \
  --add-edge svelo-flows/src,svelo-flow-backend/src \
  --add-edge svelo-flows/src,svelo-flow-clike/src \
  --add-edge svelo-flows/src,svelo-flow-dotnet/src \
  --add-edge svelo-flows/src,svelo-flow-jvm/src \
  --add-edge svelo-flows/src,svelo-flow-node/src \
  --add-edge svelo-flows/src,svelo-flow-python/src \
  --add-edge svelo-flows/src,svelo-flow-rust/src \
  --add-edge svelo-flows/src,svelo-flow-server/src \
  --add-edge svelo-flows/src,svelo-flow-web/src \
  --add-edge svelo-flows/src,svelo-core/src \
  --add-edge svelo-runtime/src,svelo-core/src \
  --cut svelo-engine/src,svelo-flow-backend/src \
  --cut svelo-engine/src,svelo-flow-clike/src \
  --cut svelo-engine/src,svelo-flow-dotnet/src \
  --cut svelo-engine/src,svelo-flow-jvm/src \
  --cut svelo-engine/src,svelo-flow-node/src \
  --cut svelo-engine/src,svelo-flow-python/src \
  --cut svelo-engine/src,svelo-flow-rust/src \
  --cut svelo-engine/src,svelo-flow-server/src \
  --cut svelo-engine/src,svelo-flow-web/src
```
