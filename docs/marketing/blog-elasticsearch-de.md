# Welcher Analyzer läuft eigentlich auf diesem Feld? Elasticsearch in Svelo

Status: redaktioneller Entwurf. Der Text beschreibt den Stand des Branches `integ/es-classdiagram` (Index-Diagramm, weitere Quellformate, OpenSearch); auf `main` liegt noch die ältere Ansicht. Erst nach dem Merge und mit der beschriebenen Version veröffentlichen. Grundlage sind [ADR 0023](../adr/0023-elasticsearch-artifacts.md), [ADR 0024](../adr/0024-project-sets.md) und deren Verlauf auf dem Branch. Die Screenshots zeigen das öffentliche Repository `elastic/examples`.

---

Wer ein System mit Elasticsearch übernimmt, sucht zuerst. Die Indizes stehen in Terraform, manchmal auch in JSON-Dateien, in Annotationen oder in einem `curl`-Aufruf irgendwo im Setup-Skript. In welchen Index ein Dienst schreibt, steht im Code dieses Dienstes. Und was mit einem Text passiert, bevor er im Index landet, verteilt sich auf Analyzer, Tokenizer und Filter, die sich gegenseitig beim Namen nennen.

Das Lästige daran ist, wie lange einfache Fragen dauern. Welcher Analyzer läuft auf dem Feld `title`, und was tut er genau? Wer benutzt diesen Stoppwort-Filter noch, bevor ich ihn anfasse? Schreibt wirklich nur ein Dienst in diesen Index? Die Antworten stehen alle im Repository, nur eben nicht an einer Stelle.

Svelo liest diese Stellen inzwischen zusammen und zeigt das Ergebnis als Index-Diagramm. In diesem Beitrag beschreibe ich, was die Ansicht kann, woher die Daten kommen und wo die Analyse bewusst aufhört.

## Kein Cluster, kein `terraform`

Vorweg die wichtigste Entscheidung: Svelo arbeitet rein statisch. Es verbindet sich mit keinem Cluster, ruft nie `terraform` auf und liest weder State noch `.tfvars` oder `.terraform/`. Gelesen werden ausschließlich Dateien unterhalb des Projektordners, höchstens 1 MiB pro Datei, ohne Symlinks nach außen und ohne Netzwerk.

Das hat einen Preis, auf den ich weiter unten eingehe. Der Gewinn ist, dass man das Werkzeug auf ein fremdes Repository loslassen kann, ohne Zugangsdaten zu brauchen oder etwas auszuführen. Was dabei herauskommt, ist eine Aussage über Deklaration und Code. Ob ein Index zur Laufzeit tatsächlich benutzt wird, belegt sie nicht.

## Das Index-Diagramm

Die Ansicht liegt in der Desktop-App im Tab „Database“. Jede erkannte Datenbank-Art bekommt dort einen Unterpunkt, im Beispiel `elasticsearch (49)` neben `redis (5)`.

Links steht eine Liste aller Objekte, gruppiert nach Diensten, Indizes je Quelle, Aliasen, Templates und Analyse-Bausteinen, mit Suchfeld und einem Filter nach Art. In der Mitte liegt das Diagramm. Es zeigt zunächst nur das gewählte Objekt mit seinen direkten Nachbarn, weil ein ganzer Cluster auf einem Bildschirm schnell unlesbar wird; über „Show whole cluster“ lässt sich trotzdem alles einblenden. Rechts stehen die Details zur gewählten Box, immer mit Datei und Zeile der Deklaration.

Ein Index erscheint als Box mit drei Abteilen, im Aufbau angelehnt an eine UML-Klasse. Oben stehen die Felder in der Form `pfad : typ {analyzer}`, Multi-Fields eingerückt unter ihrem Feld. Darunter folgen die Settings und die im Index deklarierten Analyzer, Tokenizer und Filter.

![Ein Index als Box, daneben zwei Analyzer und der Stoppwort-Filter, den beide verwenden](media/es-filter-stop.png)

Im Bild ist der Filter `english_stop_questions` ausgewählt. Die Detailspalte zeigt seinen Typ und die vollständige Stoppwortliste, und unter „Used by“ stehen die beiden Analyzer, die ihn einbinden: `english_bigrams` und `english_questions`. Damit ist die Frage von oben beantwortet. Wer diese Liste ändert, ändert das Verhalten von `body`, `expansions` und `title` samt ihren `bigrams`-Multi-Fields.

### Analyzer als Kette

Analyzer haben eine eigene Box bekommen, weil sie in der Praxis der Teil sind, den man am häufigsten nachschlagen muss. Die Box zeigt die Kette in der Reihenfolge, in der Elasticsearch sie abarbeitet, also erst Char-Filter, dann den Tokenizer, dann die Filter. Der Tokenizer ist farblich abgesetzt. Selbst deklarierte Bausteine sind gefüllt dargestellt, eingebaute wie `standard` oder `lowercase` nur umrandet.

Um das zu unterscheiden, kennt Svelo die eingebauten Namen aus der Referenz zu Elasticsearch 8.x. Taucht ein Name auf, der weder deklariert noch eingebaut ist, gibt es dafür keine Warnung. Das war eine bewusste Abwägung: Solche Namen kommen fast immer aus Plugins wie ICU oder kuromoji, und eine Warnung, die meistens falsch ist, liest nach kurzer Zeit niemand mehr.

Deklarierte Tokenizer und Filter stehen wiederum als eigene Boxen daneben, mit ihren Parametern.

![Der Analyzer url mit seinem Pattern-Tokenizer und dessen Parametern](media/es-tokenizer-pattern.png)

Hier führt die gestrichelte Kante vom Index über den Analyzer `url` zu dessen Tokenizer `non_word_pattern_tokenizer`. Dass er ein Pattern-Tokenizer mit dem Ausdruck `[\W_]+` ist und Groß- und Kleinschreibung ignoriert, steht direkt in der Box.

### Vom Feld zur Kette

Der kürzeste Weg von einem Feld zu seiner Analyse ist der Feld-Fokus. Ein Klick auf eine Feldzeile blendet alles ab, was nicht zur Analyse dieses Felds gehört. Rechts erscheinen dann zwei Tabellen, eine für die Kette beim Indexieren und eine für die Kette bei der Suche, Stufe für Stufe mit den jeweiligen Parametern.

![Fokus auf das Feld expansions: nur seine Analyse-Kette bleibt hervorgehoben, rechts Index- und Such-Kette](media/es-field-focus.png)

Welcher Analyzer für ein Feld gilt, ergibt sich nicht immer aus dem Mapping allein. Svelo folgt deshalb den Regeln von Elasticsearch: Ein `text`-Feld ohne eigenen `analyzer` bekommt den Analyzer `default`, sofern einer deklariert ist. Fehlt der `search_analyzer`, greift `default_search` und danach der Index-Analyzer. Unterscheiden sich die beiden Ketten eines Felds, weist die Detailspalte darauf hin, ohne das zu bewerten. Oft genug ist genau das gewollt.

Der Rest der Ansicht ist schnell erklärt. Die Kanten unterscheiden, ob ein Dienst schreibt oder liest, ob ein Alias auf einen Index zeigt, ob ein Template ein Index-Muster abdeckt oder ob ein Index auf eine Pipeline oder ILM-Policy verweist. Über vier Schalter lassen sich Dienste, Analyse-Bausteine und Multi-Fields ausblenden und die Feldlisten einklappen. Belegstellen in den Details öffnen die Datei im Editor.

## Woher die Definitionen kommen

Angefangen hat das Ganze mit Terraform und dem Provider `elastic/elasticstack`. In echten Repositories reicht das nicht weit, denn Index-Definitionen werden auf erstaunlich viele Arten abgelegt. Inzwischen liest Svelo folgende Quellen, und alle füllen dasselbe Modell:

| Quelle | Was gelesen wird |
| --- | --- |
| Terraform | Provider `elastic/elasticstack`, `opensearch-project/opensearch` und `phillbaker/elasticsearch` |
| JSON- und YAML-Dateien | Definitionen von Indizes, Templates, Pipelines und Policies |
| Spring Data | Annotationen von Spring Data Elasticsearch und OpenSearch, einschließlich referenzierter Mapping-Dateien im Klassenpfad |
| Python | Dokumentklassen aus `elasticsearch-dsl`, `opensearch-dsl` und `django-elasticsearch-dsl` |
| HTTP | `.http`-Dateien und `curl`-Aufrufe in Skripten, Dockerfiles und Makefiles |
| Code | JSON-Strings, die in Java, C#, Python oder TypeScript als Body an einen Index- oder Template-Aufruf gehen |

Heikel waren die losen JSON-Dateien, weil in einem Repository sehr viel JSON liegt, das nichts mit Elasticsearch zu tun hat. Svelo entscheidet anhand der Schlüssel auf oberster Ebene, ob eine Datei eine Definition ist. Eine `package.json`, ein OpenAPI-Dokument oder ein Kubernetes-Manifest fallen dabei durch, und zu jeder dieser Regeln gibt es einen Test mit einem Gegenbeispiel. Hat eine Definitionsdatei keinen Namen, wird sie nach der Datei benannt, und der Beleg weist das als Annahme aus.

Erkannt werden neben Indizes und Aliasen auch Index- und Component-Templates, ILM-Policies, Ingest-Pipelines, Transforms, Watches, Enrich-Policies, Snapshot-Lifecycles, Stored Scripts und Search Templates, dazu Data Views und Alerting Rules aus Kibana.

OpenSearch läuft über dasselbe Modell. Die Objekte sind entsprechend gekennzeichnet, ISM-Policies gibt es als eigene Art. Kommt derselbe Index-Name in beiden Produkten vor, bleiben es zwei Objekte.

### Terraform ohne feste Werte

Die meiste Arbeit steckt in einem unscheinbaren Punkt. Kaum jemand schreibt ein Mapping als festen JSON-Block in die Ressource. Es liegt in einem `local`, wird mit `merge()` aus Bausteinen zusammengesetzt, per `for` aus einer Liste erzeugt oder mit `jsondecode(file(...))` aus einer Datei geholt.

Svelo wertet solche Ausdrücke aus, soweit sich das Ergebnis ohne Ausführung sicher bestimmen lässt. Dazu gehören `locals`, Verweise auf andere Indizes im selben Modul, `jsonencode` und `jsondecode`, `merge()` und `concat()`, `for`-Ausdrücke über feste Listen und Maps mit `if`-Filter sowie Dateien unterhalb des Projektordners. Das gilt für Namen genauso wie für Mapping, Settings und Analyse, über bis zu fünf Verweise hinweg. Ein Kreisverweis endet als Lücke und nicht in einer Endlosschleife.

Ein Detail am Rand: Terraform sortiert bei `jsonencode` die Schlüssel. Damit die Felder im Diagramm in derselben Reihenfolge stehen, in der sie beim Cluster ankommen, sortiert Svelo an diesen Stellen ebenfalls.

## Wer liest, wer schreibt

Die zweite Hälfte der Karte kommt aus dem Code der Dienste. Svelo durchsucht Dateien, die einen Elasticsearch-Client einbinden, nach fest geschriebenen Index-Namen. Unterstützt werden die offiziellen Clients für Java (`co.elastic.clients`, `org.elasticsearch`), C# (NEST und `Elastic.Clients.Elasticsearch`), Python (`elasticsearch-py`) und TypeScript (`@elastic/elasticsearch`).

Ob ein Zugriff als Schreiben oder Lesen zählt, entscheidet der Aufruf. `IndexRequest`, `Bulk` und `update` schreiben, `Search`, `Count` und `Get` lesen. Passt ein Aufruf in keine der beiden Listen, bleibt der Zugriff „unbekannt“ und wird ausdrücklich nicht als Schreiber gezählt. Steht der Index-Name in einer Konstante desselben Dienstes, wird sie aufgelöst, und der Beleg nennt Aufruf und Deklaration.

## Fünf Befunde

Sobald Deklarationen und Zugriffe nebeneinander liegen, fallen Widersprüche auf. Ein konstruiertes Beispiel:

```hcl
resource "elasticstack_elasticsearch_index" "orders" {
  name           = "orders-v1"
  final_pipeline = "enrich-orders"   # nirgends deklariert
}
```

```java
var a = new IndexRequest("orders-v1");      // Dienst A und Dienst B tun das beide
var b = new IndexRequest("orders-archive"); // nirgends deklariert
```

Hier meldet Svelo dreierlei. Die Pipeline `enrich-orders` wird referenziert, aber nicht deklariert (`undeclared_pipeline`). Der Index `orders-archive` wird im Code benutzt und passt zu keinem deklarierten Index, Alias oder Template-Muster (`undeclared_index`). Und in `orders-v1` schreiben zwei Dienste (`shared_write_index`), wobei ein Alias mit genau einem Ziel als dieses Ziel zählt.

Zwei weitere Befunde betreffen Kibana: eine Data View, deren Muster auf nichts Deklariertes passt (`uncovered_pattern`), und eine Alerting Rule, die einen unbekannten Index nennt (`alert_undeclared_index`). Muster werden als Glob verglichen, `logs-*` deckt also auch `logs-app-*` ab.

Mir ist wichtig, wie diese Befunde einzuordnen sind. Sie beruhen auf Konfiguration und sind damit Hinweise, keine Fehler. Deshalb stehen sie in der Diensttopologie und lassen einen Build über das `check`-Gate nicht scheitern. War die Analyse an einer Stelle lückenhaft, steht das am Befund dabei.

## Mehrere Repositories, eine Karte

In vielen Projekten liegt die Infrastruktur in einem eigenen Repository und der Code in mehreren anderen. Einzeln analysiert ist das Ergebnis dann wertlos: Das eine Repository zeigt Indizes, die scheinbar niemand benutzt, die anderen zeigen lauter nicht deklarierte Indizes.

Dafür gibt es Projekt-Sets. Eine kleine Datei fasst 2 bis 16 Ordner zusammen:

```toml
# search.svelo-set.toml
name = "search"
projects = ["infra", "adapter"]
```

```sh
svelo services --set search.svelo-set.toml
```

In der Desktop-App legt ein Dialog diese Datei an. Jeder Ordner wird weiterhin für sich analysiert, keine Analyse greift in einen fremden Ordner. Zusammengeführt wird am Ende nur das Elasticsearch-Modell, und erst danach werden die Befunde berechnet. In der Liste tragen Gruppen aus anderen Projekten deren Namen. Die Alternative wäre gewesen, Deklarationen über die Konfiguration zu exportieren und in den anderen Repositories zu importieren. Ich habe mich dagegen und für das Zusammenstellen im Dialog entschieden.

## Painless zählt als Code

Painless-Skripte tauchen in keiner Code-Metrik auf, obwohl in Ingest-Pipelines oft erstaunlich viel Logik steckt. Svelo führt jede `.painless`-Datei und jedes fest geschriebene Inline-Skript aus Terraform als eigene Methode mit Komplexitätswert. Ein Skript mit zwanzig Verzweigungen fällt damit genauso auf wie eine entsprechende Methode in Java.

## Wo die Analyse aufhört

Der Grundsatz des Projekts lautet, dass Unbekanntes unbekannt bleibt. Für Elasticsearch heißt das konkret:

- Werte hinter Variablen ohne festen Default, hinter `each.`, Modul-Outputs, Data Sources oder Bedingungen werden nicht geraten. Sie erscheinen als Analyselücke mit Angabe der Datei, und das Modell gilt als unvollständig.
- `.tfvars` und als sensibel markierte Variablen werden grundsätzlich nicht gelesen.
- Eine Datei, die nach einer Elasticsearch-Definition aussieht, sich aber nicht parsen lässt, wird als Lücke gemeldet und nicht stillschweigend übergangen.
- Templates vererben ihre Analyse im Diagramm nicht an die Indizes, die sie abdecken. Das würde Prioritäten und Reihenfolgen voraussetzen, die erst zur Laufzeit feststehen.
- Synonym- und Stoppwort-Dateien, die über `synonyms_path` oder `stopwords_path` eingebunden sind, liegen auf den Knoten und sind im Repository meist nicht vorhanden.
- Eine Token-Vorschau wie bei `_analyze` gibt es nicht, weil sie einen Cluster bräuchte.
- Rollen, Benutzer, Saved Objects und der Inhalt von Abfragen sind nicht Teil der Analyse.
- In einem Projekt-Set kommen Dienste, Abhängigkeiten und Datenspeicher vorerst nur aus dem ersten Projekt.

## Ausprobieren

```sh
svelo services .                 # Text
svelo services . --format json   # mit Mapping, Settings und Analyse je Index
svelo-desktop .                  # Tab „Database“, Unterpunkt elasticsearch
```

Coding-Agenten erhalten dieselbe Karte über das MCP-Werkzeug `service_topology`. Die Mapping-Details fehlen dort, damit die Antwort klein bleibt.

Svelo ist ein nicht-kommerzielles Open-Source-Projekt unter MIT OR Apache-2.0. Über Rückmeldungen freue ich mich, am meisten über solche mit einem öffentlichen Repository, an dem sich ein Verhalten nachvollziehen lässt.
