//! arc42 sections for ODCS data contracts (ADR 0027):
//! Chapter 3 (declared data interfaces), Chapter 10 (declared SLAs & quality rules),
//! and Chapter 12 (domain/contract glossary entries). Emits nothing when absent.
use std::fmt::Write;

use svelo_core::{DocLang, ServiceTopology};

use crate::arc42_blocks::Arc42Inputs;
use crate::arc42_text::{LIMIT, cell, note, table};

/// Chapter 3: ODCS data contracts alongside API contracts.
pub(crate) fn chapter3_data_contracts(input: &Arc42Inputs<'_>, md: &mut String) {
    render_chapter3(input.services, input.lang, md);
}

fn render_chapter3(services: &ServiceTopology, l: DocLang, md: &mut String) {
    render_chapter3_odcs(services, l, md);
    render_chapter3_ossie(services, l, md);
}

fn render_chapter3_odcs(services: &ServiceTopology, l: DocLang, md: &mut String) {
    let dc = &services.data_contracts;
    if dc.contracts.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### Declared data contracts (ODCS)\n\nSource: `kind: DataContract` (ODCS v3.x) discovered in the repository. Declared contracts do not prove runtime compliance.\n\n",
        "\n### Deklarierte Datenverträge (ODCS)\n\nQuelle: `kind: DataContract` (ODCS v3.x) aus dem Repository. Deklarierte Verträge belegen keine Laufzeit-Konformität.\n\n",
    ));
    table(
        md,
        t(
            "| Contract | Version / Status | Domain | Owner | Objects | Source |\n| --- | --- | --- | --- | --- | --- |",
            "| Vertrag | Version / Status | Domäne | Verantwortlich | Objekte | Quelle |\n| --- | --- | --- | --- | --- | --- |",
        ),
        dc.contracts
            .iter()
            .take(LIMIT)
            .map(|c| {
                let owner = c
                    .team
                    .as_ref()
                    .and_then(|tm| tm.name.as_deref())
                    .or(c.service.as_deref())
                    .unwrap_or("—");
                let status = if c.status.is_empty() {
                    "active"
                } else {
                    &c.status
                };
                let ver = if c.version.is_empty() {
                    status.to_string()
                } else {
                    format!("{} ({status})", c.version)
                };
                format!(
                    "| {} | {} | {} | {} | {} | `{}:{}` |",
                    cell(&c.name),
                    cell(&ver),
                    cell(c.domain.as_deref().unwrap_or("—")),
                    cell(owner),
                    c.objects.len(),
                    cell(&c.file),
                    c.line
                )
            })
            .collect(),
        t("No ODCS data contracts.", "Keine ODCS-Datenverträge."),
    );
    note(l, md, dc.contracts.len());
    if !dc.findings.is_empty() {
        md.push_str(t(
            "\n**Data contract findings:**\n\n",
            "\n**Befunde zu Datenverträgen:**\n\n",
        ));
        for f in dc.findings.iter().take(LIMIT) {
            let _ = writeln!(
                md,
                "- `{}` on `{}`: {}",
                cell(&f.kind),
                cell(&f.subject),
                cell(&f.message)
            );
        }
        note(l, md, dc.findings.len());
    }
}

fn render_chapter3_ossie(services: &ServiceTopology, l: DocLang, md: &mut String) {
    let sm = &services.semantic_models;
    if sm.models.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### Semantic models (Apache Ossie)\n\nSource: Apache Ossie YAML/JSON semantic models discovered in the repository.\n\n",
        "\n### Semantikmodelle (Apache Ossie)\n\nQuelle: Apache-Ossie-YAML/JSON-Semantikmodelle aus dem Repository.\n\n",
    ));
    table(
        md,
        t(
            "| Model | Spec version | Datasets | Relationships | Metrics | Source |\n| --- | --- | --- | --- | --- | --- |",
            "| Modell | Spec-Version | Datasets | Beziehungen | Metriken | Quelle |\n| --- | --- | --- | --- | --- | --- |",
        ),
        sm.models
            .iter()
            .take(LIMIT)
            .map(|m| {
                format!(
                    "| {} | {} | {} | {} | {} | `{}:{}` |",
                    cell(&m.name),
                    cell(&m.version),
                    m.datasets.len(),
                    m.relationships.len(),
                    m.metrics.len(),
                    cell(&m.file),
                    m.line
                )
            })
            .collect(),
        t("No Apache Ossie models.", "Keine Apache-Ossie-Modelle."),
    );
    note(l, md, sm.models.len());
}

/// Chapter 10: declared ODCS SLAs and quality rules (never runtime measurements).
pub(crate) fn chapter10_data_slas(input: &Arc42Inputs<'_>, md: &mut String) {
    render_chapter10(input.services, input.lang, md);
}

fn render_chapter10(services: &ServiceTopology, l: DocLang, md: &mut String) {
    let contracts = &services.data_contracts.contracts;
    let mut rows_out = Vec::new();
    for c in contracts {
        for s in &c.sla {
            let target = match (&s.value, &s.unit) {
                (Some(v), Some(u)) => format!("{v} {u}"),
                (Some(v), None) => v.clone(),
                _ => "—".into(),
            };
            rows_out.push(format!(
                "| {} | SLA | {} | {} | {} |",
                cell(&c.name),
                cell(&s.property),
                cell(&target),
                cell(s.description.as_deref().unwrap_or("—")),
            ));
        }
        for q in &c.quality {
            let target = q.rule.as_deref().unwrap_or("—");
            let prop = q.column.as_deref().unwrap_or(&q.kind);
            rows_out.push(format!(
                "| {} | {} | {} | {} | {} |",
                cell(&c.name),
                cell(&q.kind),
                cell(prop),
                cell(target),
                cell(q.description.as_deref().unwrap_or("—")),
            ));
        }
    }
    if rows_out.is_empty() {
        return;
    }
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### Declared data quality & SLAs (ODCS)\n\nDeclared in ODCS contracts; not measured at runtime by Svelo.\n\n",
        "\n### Deklarierte Datenqualität & SLAs (ODCS)\n\nIn ODCS-Verträgen deklariert; von Svelo nicht zur Laufzeit gemessen.\n\n",
    ));
    let total = rows_out.len();
    table(
        md,
        t(
            "| Contract | Kind | Property / Scope | Rule / Target | Description |\n| --- | --- | --- | --- | --- |",
            "| Vertrag | Art | Feld / Umfang | Regel / Ziel | Beschreibung |\n| --- | --- | --- | --- | --- |",
        ),
        rows_out.into_iter().take(LIMIT).collect(),
        "",
    );
    note(l, md, total);
}

/// Chapter 12: ODCS domain / purpose / AI-context glossary rows.
pub(crate) fn chapter12_data_glossary(input: &Arc42Inputs<'_>, md: &mut String) {
    render_chapter12(input.services, md);
}

fn render_chapter12(services: &ServiceTopology, md: &mut String) {
    let mut entries = odcs_glossary_rows(&services.data_contracts.contracts);
    entries.extend(ossie_glossary_rows(&services.semantic_models.models));
    for row in entries.into_iter().take(LIMIT) {
        let _ = writeln!(md, "{row}");
    }
}

fn odcs_glossary_rows(contracts: &[svelo_core::DataContract]) -> Vec<String> {
    let mut entries = Vec::new();
    for c in contracts {
        let mut parts = Vec::new();
        if let Some(d) = &c.domain {
            parts.push(format!("domain `{d}`"));
        }
        if let Some(p) = &c.purpose {
            parts.push(p.clone());
        }
        if let Some(ai) = &c.ai_context {
            parts.push(format!("AI context: {ai}"));
        }
        if !parts.is_empty() {
            entries.push(format!(
                "| {} (ODCS) | {} |",
                cell(&c.name),
                cell(&parts.join(" · "))
            ));
        }
    }
    entries
}

fn ossie_glossary_rows(models: &[svelo_core::SemanticModel]) -> Vec<String> {
    let mut entries = Vec::new();
    for m in models {
        for metric in &m.metrics {
            let mut parts = Vec::new();
            if let Some(d) = &metric.description {
                parts.push(d.clone());
            }
            if let Some(sql) = &metric.expression_sql {
                parts.push(format!("`{sql}`"));
            }
            if let Some(ai) = &metric.ai_context {
                parts.push(format!("AI context: {ai}"));
            }
            if !parts.is_empty() {
                entries.push(format!(
                    "| {}.{} (Ossie metric) | {} |",
                    cell(&m.name),
                    cell(&metric.name),
                    cell(&parts.join(" · "))
                ));
            }
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{DataContract, DataContractSla};

    #[test]
    fn emits_odcs_sections_only_when_contracts_exist() {
        let mut services = ServiceTopology::default();
        let mut md = String::new();
        render_chapter3(&services, DocLang::En, &mut md);
        render_chapter10(&services, DocLang::En, &mut md);
        render_chapter12(&services, &mut md);
        assert!(md.is_empty());

        services.data_contracts.contracts.push(DataContract {
            id: "urn:dc:orders".into(),
            name: "orders".into(),
            api_version: "v3.2.0".into(),
            status: "active".into(),
            domain: Some("checkout".into()),
            purpose: Some("Orders contract".into()),
            file: "contracts/orders.yaml".into(),
            line: 2,
            sla: vec![DataContractSla {
                property: "latency".into(),
                value: Some("60".into()),
                unit: Some("s".into()),
                description: None,
            }],
            ..Default::default()
        });
        render_chapter3(&services, DocLang::En, &mut md);
        render_chapter10(&services, DocLang::En, &mut md);
        render_chapter12(&services, &mut md);
        assert!(md.contains("Declared data contracts (ODCS)"));
        assert!(md.contains("Declared data quality & SLAs (ODCS)"));
        assert!(md.contains("| orders (ODCS) |"));
    }
}
