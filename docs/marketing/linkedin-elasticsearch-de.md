# LinkedIn-Post: Elasticsearch in Svelo

Status: Entwurf zum [Blogbeitrag](blog-elasticsearch-de.md). Erst nach dessen Veröffentlichung posten; `<LINK>` durch die veröffentlichte Adresse ersetzen. Bild: `media/es-field-focus.png` (nach Korrektur der Überlappung neu aufnehmen).

---

Welcher Analyzer läuft eigentlich auf diesem Feld?

In Projekten mit Elasticsearch ist das eine erstaunlich zähe Frage. Das Mapping steht in Terraform oder in einer JSON-Datei, der Analyzer verweist auf Tokenizer und Filter, und wer in den Index schreibt, steht im Code der Dienste.

Svelo liest das jetzt zusammen und zeigt es als Index-Diagramm:

→ jeder Index mit Feldern, Settings und Analyse
→ Analyzer als Kette aus Tokenizer und Filtern, mit Parametern
→ ein Klick auf ein Feld zeigt seine Kette beim Indexieren und bei der Suche
→ welche Dienste lesen und schreiben, und was im Code benutzt, aber nie deklariert wird

Das Ganze funktioniert rein statisch, ohne Cluster und ohne Zugangsdaten. Gelesen werden Terraform, JSON und YAML, Spring Data, die Python-DSL und curl-Aufrufe in Skripten, für Elasticsearch und OpenSearch.

Was sich nicht sicher bestimmen lässt, erscheint als Lücke und wird nicht geraten.

Den ausführlichen Beitrag mit Screenshots gibt es hier: <LINK>

Svelo ist Open Source (MIT/Apache-2.0).

#Elasticsearch #OpenSearch #Softwarearchitektur #OpenSource
