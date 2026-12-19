//! arc42 security & data-protection sections (ADR 0033):
//! - Chapter 8: static trust boundaries, separated declared vs. heuristic data
//!   classifications, static PII lineage paths, and open architect questions.
//! - Chapter 10: static boundary findings (split by evidence tier), datastore
//!   exposure summary, and configured `[security.trust_boundaries]` gate rules.
//!
//! Emits nothing when no trust-boundary data or gate config is present,
//! keeping existing arc42 documents byte-identical.

use std::fmt::Write;

use svelo_core::display::one_line;
use svelo_core::{
    BoundaryFinding, ClassificationEvidenceLevel, DataClassification, DataLineagePath, DocLang,
    TrustBoundaryModel, TrustZone,
};

use crate::arc42_blocks::Arc42Inputs;
use crate::arc42_text::{LIMIT, cell, fill, note, table, yes};

fn safe_cell(s: &str) -> String {
    cell(&one_line(s))
}

fn safe_code(s: &str) -> String {
    let cleaned = one_line(s);
    format!("`{}`", cleaned.replace('`', "'").replace('|', "\\|"))
}

/// Chapter 8: static trust boundaries, two-tier data classification, and PII lineage.
pub(crate) fn chapter8_security(input: &Arc42Inputs<'_>, md: &mut String, q: &mut Vec<String>) {
    let tb = &input.services.trust_boundaries;
    if tb.zones.is_empty() && tb.classifications.is_empty() && tb.lineage.is_empty() {
        return;
    }
    let l = input.lang;
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### Trust boundaries and data classification (static)\n\nSource: static deployment configuration, schemas, contracts, annotations and code. Static observations do not prove runtime network policies, reverse-proxy authentication or field-level masking.\n\n",
        "\n### Vertrauensgrenzen und Datenklassifikation (statisch)\n\nQuelle: statische Deployment-Konfiguration, Schemata, Verträge, Annotationen und Quellcode. Statische Beobachtungen belegen weder Laufzeit-Netzwerkrichtlinien noch Reverse-Proxy-Authentifizierung oder Feldmaskierung.\n\n",
    ));
    render_zones(tb, l, md);
    render_classifications(tb, l, md);
    render_lineage(tb, l, md);
    push_chapter8_questions(tb, l, q);
}

fn render_zones(tb: &TrustBoundaryModel, l: DocLang, md: &mut String) {
    if tb.zones.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    let rows_out: Vec<String> = tb
        .zones
        .iter()
        .take(LIMIT)
        .map(|z| {
            let exposure = z
                .datastore_exposure
                .map_or("—".into(), |e| safe_cell(e.as_str()));
            let ev = z
                .evidence
                .first()
                .map(|e| format!("{} · {}", safe_cell(&e.file), safe_cell(&e.pointer)))
                .unwrap_or_else(|| t("none", "keiner").into());
            format!(
                "| {} | `{}` | {} | {} |",
                safe_cell(&z.service),
                z.zone.as_str(),
                exposure,
                ev
            )
        })
        .collect();
    table(
        md,
        t(
            "| Service | Trust zone | Datastore exposure | Evidence |\n| --- | --- | --- | --- |",
            "| Dienst | Vertrauenszone | Datastore-Exposition | Beleg |\n| --- | --- | --- | --- |",
        ),
        rows_out,
        "",
    );
    note(l, md, tb.zones.len());
}

fn render_classifications(tb: &TrustBoundaryModel, l: DocLang, md: &mut String) {
    let declared: Vec<&DataClassification> = tb
        .classifications
        .iter()
        .filter(|c| c.evidence_level == ClassificationEvidenceLevel::Declared)
        .collect();
    let heuristic: Vec<&DataClassification> = tb
        .classifications
        .iter()
        .filter(|c| c.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate)
        .collect();
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    if !declared.is_empty() {
        md.push_str(t(
            "#### Declared data classifications\n\n",
            "#### Deklarierte Datenklassifikationen\n\n",
        ));
        render_classification_table(&declared, l, md);
    }
    if !heuristic.is_empty() {
        md.push_str(t(
            "#### Heuristic PII candidates (unverified)\n\nNaming-based static candidates; confirm or override via ODCS contract, code annotation or `[security.data_classification]`.\n\n",
            "#### Heuristische PII-Kandidaten (ungeprüft)\n\nNamensbasierte statische Kandidaten; über ODCS-Vertrag, Code-Annotation oder `[security.data_classification]` bestätigen oder überschreiben.\n\n",
        ));
        render_classification_table(&heuristic, l, md);
    }
}

fn render_classification_table(items: &[&DataClassification], l: DocLang, md: &mut String) {
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    let rows_out = items
        .iter()
        .take(LIMIT)
        .map(|c| {
            format!(
                "| {} | {} | `{}` | `{}` | {} | {} |",
                safe_cell(&c.target),
                c.field.as_deref().map_or("—".into(), safe_cell),
                c.classification.as_str(),
                c.source.as_str(),
                c.service.as_deref().map_or("—".into(), safe_cell),
                c.search_policy
                    .map_or("—".into(), |p| format!("`{}`", p.as_str())),
            )
        })
        .collect();
    table(
        md,
        t(
            "| Target | Field | Sensitivity | Source | Service | Search policy |\n| --- | --- | --- | --- | --- | --- |",
            "| Ziel | Feld | Sensitivität | Quelle | Dienst | Suchrichtlinie |\n| --- | --- | --- | --- | --- | --- |",
        ),
        rows_out,
        "",
    );
    note(l, md, items.len());
}

fn render_lineage(tb: &TrustBoundaryModel, l: DocLang, md: &mut String) {
    if tb.lineage.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "#### Static PII lineage paths\n\nStatic reachability paths across services, datastores and search indices; runtime filtering or reverse-proxy authentication is not ruled out.\n\n",
        "#### Statische PII-Datenflusspfade\n\nStatische Erreichbarkeitspfade über Dienste, Datastores und Suchindizes; Laufzeitfilterung oder Reverse-Proxy-Authentifizierung sind nicht ausgeschlossen.\n\n",
    ));
    let rows_out = tb
        .lineage
        .iter()
        .take(LIMIT)
        .map(|p| lineage_row(p, l))
        .collect();
    table(
        md,
        t(
            "| Source table | Sensitivity | Evidence level | Boundary zone | Boundary auth | Path |\n| --- | --- | --- | --- | --- | --- |",
            "| Quelltabelle | Sensitivität | Evidenzstufe | Grenzzone | Grenz-Auth | Pfad |\n| --- | --- | --- | --- | --- | --- |",
        ),
        rows_out,
        "",
    );
    note(l, md, tb.lineage.len());
}

fn lineage_row(p: &DataLineagePath, l: DocLang) -> String {
    let tier = match p.evidence_level {
        ClassificationEvidenceLevel::Declared => l.pick("Declared", "Deklariert"),
        ClassificationEvidenceLevel::HeuristicCandidate => {
            l.pick("Heuristic candidate", "Heuristischer Kandidat")
        }
    };
    let auth = p
        .boundary_auth
        .map_or("—".into(), |a| format!("`{}`", a.as_str()));
    let path = p
        .hops
        .iter()
        .map(|h| safe_cell(&h.node))
        .collect::<Vec<_>>()
        .join(" → ");
    format!(
        "| {} | `{}` | {} | `{}` | {} | {} |",
        safe_cell(&p.source_table),
        p.classification.as_str(),
        tier,
        p.boundary_zone.as_str(),
        auth,
        path
    )
}

fn push_chapter8_questions(tb: &TrustBoundaryModel, l: DocLang, q: &mut Vec<String>) {
    let unknown: Vec<String> = tb
        .zones
        .iter()
        .filter(|z| z.zone == TrustZone::Unknown)
        .map(|z| safe_cell(&z.service))
        .collect();
    if !unknown.is_empty() {
        let list = unknown[..unknown.len().min(8)].join(", ");
        let tpl = l.pick(
            "Confirm the deployment trust zone for services currently classified as `unknown`: {}.",
            "Vertrauenszone für Dienste mit aktuellem Status `unknown` bestätigen: {}.",
        );
        q.push(fill(tpl, &[&list]));
    }
    let heuristic_count = tb
        .classifications
        .iter()
        .filter(|c| c.evidence_level == ClassificationEvidenceLevel::HeuristicCandidate)
        .count();
    if heuristic_count > 0 {
        let tpl = l.pick(
            "Review {} unverified heuristic PII candidate(s) and confirm or exclude them in ODCS contracts, code annotations or `[security.data_classification]`.",
            "{} ungeprüfte heuristische PII-Kandidaten prüfen und über ODCS-Verträge, Code-Annotationen oder `[security.data_classification]` bestätigen oder ausschließen.",
        );
        q.push(fill(tpl, &[&heuristic_count]));
    }
}

/// Chapter 10: static security-boundary findings, datastore exposure, and configured gate rules.
pub(crate) fn chapter10_security_boundaries(input: &Arc42Inputs<'_>, md: &mut String) {
    let tb = &input.services.trust_boundaries;
    let cfg = &input.config.security.trust_boundaries;
    if tb.findings.is_empty() && tb.summary.public_datastores == 0 && cfg.is_default() {
        return;
    }
    let l = input.lang;
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### Security boundaries and data-protection findings (static)\n\nStatic observations from trust-boundary and PII-lineage analysis; missing findings do not prove runtime security.\n\n",
        "\n### Sicherheitsgrenzen und Datenschutz-Befunde (statisch)\n\nStatische Beobachtungen aus Vertrauensgrenzen- und PII-Datenflussanalyse; fehlende Befunde belegen keine Laufzeitsicherheit.\n\n",
    ));
    let declared_n = tb
        .findings
        .iter()
        .filter(|f| f.evidence_level == ClassificationEvidenceLevel::Declared)
        .count();
    let heuristic_n = tb.findings.len() - declared_n;
    let summary_tpl = t(
        "- Public datastores observed: {} · Declared boundary findings: {} · Heuristic candidate findings: {}",
        "- Beobachtete öffentliche Datastores: {} · Deklarierte Grenzbefunde: {} · Heuristische Kandidatenbefunde: {}",
    );
    let _ = writeln!(
        md,
        "{}",
        fill(
            summary_tpl,
            &[&tb.summary.public_datastores, &declared_n, &heuristic_n]
        )
    );
    let gate_tpl = t(
        "- Configured `[security.trust_boundaries]` gate: enabled {}, include heuristic candidates {}, errors {}, disabled {}\n",
        "- Konfiguriertes `[security.trust_boundaries]`-Gate: aktiv {}, heuristische Kandidaten einbeziehen {}, Fehler {}, deaktiviert {}\n",
    );
    let errors_str = list_or_dash(&cfg.errors);
    let disabled_str = list_or_dash(&cfg.disabled);
    let _ = writeln!(
        md,
        "{}",
        fill(
            gate_tpl,
            &[
                &yes(l, cfg.check),
                &yes(l, cfg.include_heuristic_in_gate),
                &errors_str,
                &disabled_str,
            ]
        )
    );
    render_findings_table(&tb.findings, l, md);
}

fn list_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "—".into()
    } else {
        items
            .iter()
            .map(|s| safe_cell(s))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn render_findings_table(findings: &[BoundaryFinding], l: DocLang, md: &mut String) {
    if findings.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    let rows_out = findings
        .iter()
        .take(LIMIT)
        .map(|f| {
            let tier = match f.evidence_level {
                ClassificationEvidenceLevel::Declared => t("Declared", "Deklariert"),
                ClassificationEvidenceLevel::HeuristicCandidate => {
                    t("Heuristic candidate", "Heuristischer Kandidat")
                }
            };
            format!(
                "| {} | {} | {} | {} | {} |",
                safe_code(&f.severity),
                tier,
                safe_code(&f.rule),
                safe_cell(&f.subject),
                safe_cell(&f.message)
            )
        })
        .collect();
    table(
        md,
        t(
            "| Severity | Evidence | Rule | Subject | Observation |\n| --- | --- | --- | --- | --- |",
            "| Schweregrad | Evidenz | Regel | Betroffen | Beobachtung |\n| --- | --- | --- | --- | --- |",
        ),
        rows_out,
        "",
    );
    note(l, md, findings.len());
}
