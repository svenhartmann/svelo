//! Rules over `SearchIndexDetail.declared` attributes: `source_disabled`, `dynamic_mode` KPI,
//! `deletion_protection_off`, `alias_without_write_index`, `template_priority_conflict`,
//! and `time_series_without_ilm`.
use super::support::{Part, finding, is_detail_kind, kpi, subject_of};
use crate::findings::{covers, search_artifact_covers};
use std::collections::BTreeMap;
use svelo_core::{ElasticsearchModel, SearchArtifact, SearchQualityConfig, ServiceDiagnostic};

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    check_detail_flags(m, &mut part);
    check_aliases(m, &mut part);
    check_template_priorities(m, &mut part);
    check_time_series_ilm(m, &mut part);
    part
}

fn check_detail_flags(m: &ElasticsearchModel, part: &mut Part) {
    let mut dynamic_counts: BTreeMap<&str, u64> = BTreeMap::new();
    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        let Some(d) = a.detail.as_ref() else { continue };
        let subj = subject_of(a);
        if d.declared.get("_source.enabled").map(String::as_str) == Some("false") {
            part.findings.push(finding(
                "source_disabled",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "`{subj}` disables `_source` (`_source.enabled = false`); update, update_by_query and reindex are unavailable."
                ),
                a.evidence.clone(),
            ));
        }
        if d.declared.get("deletion_protection").map(String::as_str) == Some("false") {
            part.findings.push(finding(
                "deletion_protection_off",
                a.scope.clone(),
                subj.clone(),
                format!("`{subj}` explicitly sets `deletion_protection = false`."),
                a.evidence.clone(),
            ));
        }
        if a.kind == "index" {
            let mode = match d.declared.get("dynamic").map(String::as_str) {
                Some("strict") => "strict",
                Some("false") => "false",
                Some("runtime") => "runtime",
                Some("true") => "true",
                _ => "default",
            };
            *dynamic_counts.entry(mode).or_default() += 1;
        }
    }
    for (mode, count) in dynamic_counts {
        part.kpis
            .push(kpi("dynamic_mode", Some(mode.into()), count as f64, None));
    }
}

fn check_aliases(m: &ElasticsearchModel, part: &mut Part) {
    for a in m.artifacts.iter().filter(|a| a.kind == "alias") {
        let targets = a.references.iter().filter(|r| r.kind == "index").count();
        if targets < 2 {
            continue;
        }
        let has_write = a
            .detail
            .as_ref()
            .and_then(|d| d.declared.get("is_write_index"))
            .is_some_and(|v| v == "true");
        if !has_write {
            let subj = subject_of(a);
            part.findings.push(finding(
                "alias_without_write_index",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "Alias `{subj}` points to {targets} indices without `is_write_index = true`; Elasticsearch rejects writes to it."
                ),
                a.evidence.clone(),
            ));
        }
    }
}

fn check_template_priorities(m: &ElasticsearchModel, part: &mut Part) {
    let mut by_scope: BTreeMap<(&str, &str), Vec<&SearchArtifact>> = BTreeMap::new();
    for a in m.artifacts.iter().filter(|a| a.kind == "index_template") {
        by_scope
            .entry((a.scope.as_str(), a.flavor.as_str()))
            .or_default()
            .push(a);
    }
    for ((scope, _), templates) in by_scope {
        check_scope_priorities(scope, &templates, part);
    }
}

fn check_scope_priorities(scope: &str, templates: &[&SearchArtifact], part: &mut Part) {
    for i in 0..templates.len() {
        for j in (i + 1)..templates.len() {
            let (a, b) = (templates[i], templates[j]);
            let prio = template_priority(a);
            if prio != template_priority(b) {
                continue;
            }
            if !a
                .patterns
                .iter()
                .any(|p| b.patterns.iter().any(|q| covers(p, q)))
            {
                continue;
            }
            let subj = format!("{} <> {}", subject_of(a), subject_of(b));
            let mut ev = a.evidence.clone();
            ev.extend(b.evidence.iter().cloned());
            part.findings.push(finding(
                "template_priority_conflict",
                scope.into(),
                subj,
                format!(
                    "Overlapping index templates `{}` and `{}` share priority {prio} (rejected by Elasticsearch).",
                    subject_of(a),
                    subject_of(b)
                ),
                ev,
            ));
        }
    }
}

fn template_priority(a: &SearchArtifact) -> i64 {
    a.detail
        .as_ref()
        .and_then(|d| d.declared.get("priority"))
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
}

fn check_time_series_ilm(m: &ElasticsearchModel, part: &mut Part) {
    let ilm_templates: Vec<&SearchArtifact> = m
        .artifacts
        .iter()
        .filter(|a| a.kind == "index_template" && has_lifecycle(a))
        .collect();
    for a in m
        .artifacts
        .iter()
        .filter(|a| matches!(a.kind.as_str(), "index" | "index_template"))
    {
        if a.flavor == "serverless" || !is_time_series(a) || has_lifecycle(a) {
            continue;
        }
        let covered = a
            .name
            .as_deref()
            .is_some_and(|n| ilm_templates.iter().any(|t| search_artifact_covers(t, n)));
        if !covered {
            let subj = subject_of(a);
            part.findings.push(finding(
                "time_series_without_ilm",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "Time-series {} `{subj}` declares no ILM policy or data stream lifecycle (API-configured ILM is not visible).",
                    a.kind
                ),
                a.evidence.clone(),
            ));
        }
    }
}

fn has_lifecycle(a: &SearchArtifact) -> bool {
    let has_ref = a.references.iter().any(|r| r.kind == "ilm_policy");
    let has_setting = a.detail.as_ref().is_some_and(|d| {
        d.settings.contains_key("lifecycle.name") || d.declared.contains_key("lifecycle")
    });
    has_ref || has_setting
}

fn is_time_series(a: &SearchArtifact) -> bool {
    if a.name.as_deref().is_some_and(has_date_or_math)
        || a.patterns.iter().any(|p| has_date_or_math(p))
    {
        return true;
    }
    a.detail.as_ref().is_some_and(|d| {
        d.declared.contains_key("data_stream")
            || d.fields
                .iter()
                .any(|f| f.path == "@timestamp" && matches!(f.kind.as_str(), "date" | "date_nanos"))
    })
}

/// Date pattern `(^|\D)(19|20)\d{2}[-._]?(0[1-9]|1[0-2])(\D|$)` or date math `<...{now...}>`.
fn has_date_or_math(s: &str) -> bool {
    s.contains("{now") || (0..s.len()).any(|i| date_at(s.as_bytes(), i))
}

fn date_at(b: &[u8], i: usize) -> bool {
    if i > 0 && b[i - 1].is_ascii_digit() {
        return false;
    }
    let century = b[i..].starts_with(b"19") || b[i..].starts_with(b"20");
    if !century || b.len() < i + 6 || !b[i + 2..i + 4].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let sep = usize::from(matches!(b.get(i + 4), Some(b'-' | b'.' | b'_')));
    let m = i + 4 + sep;
    if b.len() < m + 2 || !b[m..m + 2].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let month = (b[m] - b'0') * 10 + (b[m + 1] - b'0');
    (1..=12).contains(&month) && b.get(m + 2).is_none_or(|c| !c.is_ascii_digit())
}
