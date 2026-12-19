//! arc42 Chapter 9 ADR enforcement and drift table (F3).
//!
//! Renders an enforcement summary and Markdown table from `insights["adr_drift"]`
//! when at least one evaluated ADR is present. Emits nothing when absent,
//! malformed, or empty so existing arc42 documents without ADRs stay byte-identical.

use std::fmt::Write;

use svelo_core::display::one_line;
use svelo_core::{
    AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrGuardAssessment, AdrGuardStatus, DocLang,
};

use crate::arc42_blocks::Arc42Inputs;
use crate::arc42_text::{LIMIT, cell, fill, note, table};

/// Chapter 9: ADR-to-code enforcement and drift overview.
pub(crate) fn chapter9_adr_drift(input: &Arc42Inputs<'_>, md: &mut String) {
    let Some(raw) = input.insights.get("adr_drift") else {
        return;
    };
    let Ok(report) = serde_json::from_value::<AdrDriftReport>(raw.clone()) else {
        return;
    };
    if report.decisions.is_empty() {
        return;
    }

    let l = input.lang;
    let t = |en: &'static str, de: &'static str| l.pick(en, de);
    md.push_str(t(
        "\n### ADR enforcement and drift\n\nSource: merged `architecture.decisions` and configured `[architecture] adr_dir` Markdown ADRs evaluated against active rules and findings.\n\n",
        "\n### ADR-Durchsetzung und Drift\n\nQuelle: zusammengeführte `architecture.decisions` und konfigurierte `[architecture] adr_dir`-Markdown-ADRs, ausgewertet gegen aktive Regeln und Befunde.\n\n",
    ));
    let s = &report.summary;
    let summary_tpl = t(
        "Summary: {} total · {} enforced · {} drifted · {} paper ADR · {} unmeasured · {} superseded.\n",
        "Zusammenfassung: {} gesamt · {} durchgesetzt · {} gedriftet · {} Papier-ADR · {} ungemessen · {} abgelöst.\n",
    );
    let _ = writeln!(
        md,
        "{}",
        fill(
            summary_tpl,
            &[
                &s.total,
                &s.enforced,
                &s.drifted,
                &s.paper_adr,
                &s.unmeasured,
                &s.superseded,
            ]
        )
    );

    let rows_out: Vec<String> = report
        .decisions
        .iter()
        .take(LIMIT)
        .map(|d| adr_row(d, l))
        .collect();
    table(
        md,
        t(
            "| ADR | Title | Decision status | Enforcement | Guards |\n| --- | --- | --- | --- | --- |",
            "| ADR | Titel | Entscheidungsstatus | Durchsetzung | Guards |\n| --- | --- | --- | --- | --- |",
        ),
        rows_out,
        "",
    );
    note(l, md, report.decisions.len());
}

fn adr_row(item: &AdrAssessment, l: DocLang) -> String {
    let decision_status = if item.decision_status.trim().is_empty() {
        "–".into()
    } else {
        safe_cell(&item.decision_status)
    };
    format!(
        "| {} | {} | {} | {} | {} |",
        safe_cell(&item.id),
        safe_cell(&item.title),
        decision_status,
        drift_status_label(item.status, l),
        format_guards(&item.guards, l),
    )
}

/// Maximum number of guards rendered per ADR row in arc42 Chapter 9.
const MAX_RENDERED_GUARDS: usize = 12;

fn format_guards(guards: &[AdrGuardAssessment], l: DocLang) -> String {
    if guards.is_empty() {
        return "–".into();
    }
    let mut rendered = guards
        .iter()
        .take(MAX_RENDERED_GUARDS)
        .map(|g| {
            format!(
                "{} ({})",
                safe_guard_code(&g.guard),
                guard_status_label(g.status, l)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if guards.len() > MAX_RENDERED_GUARDS {
        let extra = guards.len() - MAX_RENDERED_GUARDS;
        let _ = write!(rendered, " (+{extra})");
    }
    rendered
}

fn drift_status_label(status: AdrDriftStatus, l: DocLang) -> &'static str {
    match status {
        AdrDriftStatus::Enforced => l.pick("enforced", "durchgesetzt"),
        AdrDriftStatus::Drifted => l.pick("drifted", "gedriftet"),
        AdrDriftStatus::PaperAdr => l.pick("paper ADR", "Papier-ADR"),
        AdrDriftStatus::Unmeasured => l.pick("unmeasured", "ungemessen"),
        AdrDriftStatus::Superseded => l.pick("superseded", "abgelöst"),
    }
}

fn guard_status_label(status: AdrGuardStatus, l: DocLang) -> &'static str {
    match status {
        AdrGuardStatus::Enforced => l.pick("enforced", "durchgesetzt"),
        AdrGuardStatus::Violated => l.pick("violated", "verletzt"),
        AdrGuardStatus::Unmeasured => l.pick("unmeasured", "ungemessen"),
        AdrGuardStatus::MissingRule => l.pick("missing rule", "Regel fehlt"),
    }
}

fn safe_cell(s: &str) -> String {
    cell(&one_line(s))
}

fn safe_guard_code(s: &str) -> String {
    let cleaned = one_line(s);
    let mut out = String::with_capacity(cleaned.len() + 2);
    out.push('`');
    for ch in cleaned.chars().take(256) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '`' => out.push('\''),
            '|' => out.push_str("\\|"),
            other => out.push(other),
        }
    }
    out.push('`');
    out
}
