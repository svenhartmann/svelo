//! Environment drift (`environment_drift`): same index or template across >= 2 scopes/origins
//! with differing fields, settings, or analysis definitions.
use super::support::{Part, is_detail_kind};
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{
    ElasticsearchModel, SearchArtifact, SearchIndexDetail, SearchQualityConfig,
    SearchQualityFinding, ServiceDiagnostic,
};

const MAX_DIFF_LINES: usize = 20;

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    let mut by_id: BTreeMap<(&str, &str, &str), Vec<&SearchArtifact>> = BTreeMap::new();
    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        let Some(name) = a.name.as_deref() else {
            continue;
        };
        if a.detail.is_none() {
            continue;
        }
        by_id
            .entry((a.kind.as_str(), a.flavor.as_str(), name))
            .or_default()
            .push(a);
    }
    for ((_, _, name), group) in by_id {
        compare_group(name, &group, &mut part);
    }
    part
}

fn scope_label(a: &SearchArtifact) -> String {
    if a.origins.is_empty() {
        a.scope.clone()
    } else {
        format!("[{}] {}", a.origins.join(","), a.scope)
    }
}

fn compare_group(name: &str, group: &[&SearchArtifact], part: &mut Part) {
    for i in 0..group.len() {
        for j in (i + 1)..group.len() {
            let (left, right) = (group[i], group[j]);
            let (ls, rs) = (scope_label(left), scope_label(right));
            if ls == rs {
                continue;
            }
            let (Some(ld), Some(rd)) = (left.detail.as_ref(), right.detail.as_ref()) else {
                continue;
            };
            let diff = diff_details(ld, rd, &ls, &rs);
            if diff.is_empty() {
                continue;
            }
            let mut shown: Vec<String> = diff.iter().take(MAX_DIFF_LINES).cloned().collect();
            if diff.len() > MAX_DIFF_LINES {
                shown.push(format!(
                    "... and {} more differences",
                    diff.len() - MAX_DIFF_LINES
                ));
            }
            let mut ev = left.evidence.clone();
            ev.extend(right.evidence.iter().cloned());
            part.findings.push(SearchQualityFinding {
                rule: "environment_drift".into(),
                scope: format!("{ls} <> {rs}"),
                subject: name.into(),
                message: format!(
                    "`{name}` differs between {ls} and {rs} ({} differences).",
                    diff.len()
                ),
                evidence: ev,
                services: Vec::new(),
                diff: shown,
            });
        }
    }
}

fn diff_details(
    left: &SearchIndexDetail,
    right: &SearchIndexDetail,
    ls: &str,
    rs: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    diff_fields(left, right, ls, rs, &mut out);
    diff_settings(left, right, ls, rs, &mut out);
    diff_analysis(left, right, ls, rs, &mut out);
    out
}

fn diff_fields(
    left: &SearchIndexDetail,
    right: &SearchIndexDetail,
    ls: &str,
    rs: &str,
    out: &mut Vec<String>,
) {
    let lm: BTreeMap<&str, _> = left.fields.iter().map(|f| (f.path.as_str(), f)).collect();
    let rm: BTreeMap<&str, _> = right.fields.iter().map(|f| (f.path.as_str(), f)).collect();
    let keys: BTreeSet<&str> = lm.keys().chain(rm.keys()).copied().collect();
    for k in keys {
        match (lm.get(k), rm.get(k)) {
            (Some(a), Some(b)) if a != b => {
                out.push(format!("field {k}: {} != {}", field_sig(a), field_sig(b)));
            }
            (Some(_), None) => out.push(format!("field {k}: only in {ls}")),
            (None, Some(_)) => out.push(format!("field {k}: only in {rs}")),
            _ => {}
        }
    }
}

fn field_sig(f: &svelo_core::SearchField) -> String {
    format!(
        "{}(a={:?},s={:?},n={:?})",
        f.kind, f.analyzer, f.search_analyzer, f.normalizer
    )
}

fn diff_settings(
    left: &SearchIndexDetail,
    right: &SearchIndexDetail,
    ls: &str,
    rs: &str,
    out: &mut Vec<String>,
) {
    let keys: BTreeSet<&str> = left
        .settings
        .keys()
        .chain(right.settings.keys())
        .map(String::as_str)
        .collect();
    for k in keys {
        match (left.settings.get(k), right.settings.get(k)) {
            (Some(a), Some(b)) if a != b => out.push(format!("setting {k}: {a} != {b}")),
            (Some(_), None) => out.push(format!("setting {k}: only in {ls}")),
            (None, Some(_)) => out.push(format!("setting {k}: only in {rs}")),
            _ => {}
        }
    }
}

fn diff_analysis(
    left: &SearchIndexDetail,
    right: &SearchIndexDetail,
    ls: &str,
    rs: &str,
    out: &mut Vec<String>,
) {
    let lm: BTreeMap<(&str, &str), &str> = left
        .analysis
        .iter()
        .map(|a| ((a.kind.as_str(), a.name.as_str()), a.definition.as_str()))
        .collect();
    let rm: BTreeMap<(&str, &str), &str> = right
        .analysis
        .iter()
        .map(|a| ((a.kind.as_str(), a.name.as_str()), a.definition.as_str()))
        .collect();
    let keys: BTreeSet<(&str, &str)> = lm.keys().chain(rm.keys()).copied().collect();
    for k @ (kind, name) in keys {
        match (lm.get(&k), rm.get(&k)) {
            (Some(a), Some(b)) if a != b => {
                out.push(format!("analysis {kind}/{name}: definition differs"));
            }
            (Some(_), None) => out.push(format!("analysis {kind}/{name}: only in {ls}")),
            (None, Some(_)) => out.push(format!("analysis {kind}/{name}: only in {rs}")),
            _ => {}
        }
    }
}
