//! Routing rules: `write_bypasses_alias`, `template_covers_nothing`, `unused_pipeline`.
use super::support::{Part, finding, kpi, subject_of};
use crate::findings::{index_parts, search_artifact_covers};
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{ElasticsearchModel, SearchQualityConfig, ServiceDiagnostic};

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    check_alias_writes(m, &mut part);
    check_templates(m, &mut part);
    check_pipelines(m, &mut part);
    part
}

fn check_alias_writes(m: &ElasticsearchModel, part: &mut Part) {
    let mut aliased_indices: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut alias_names: BTreeSet<&str> = BTreeSet::new();
    for a in m.artifacts.iter().filter(|a| a.kind == "alias") {
        let Some(aname) = a.name.as_deref() else {
            continue;
        };
        alias_names.insert(aname);
        for r in a.references.iter().filter(|r| r.kind == "index") {
            aliased_indices
                .entry(r.name.as_str())
                .or_default()
                .insert(aname);
        }
    }
    let mut total_writes = 0u64;
    let mut via_alias = 0u64;
    for u in m.usages.iter().filter(|u| u.access == "write") {
        for idx in index_parts(&u.index) {
            total_writes += 1;
            if alias_names.contains(idx) {
                via_alias += 1;
            } else if let Some(aliases) = aliased_indices.get(idx) {
                let mut f = finding(
                    "write_bypasses_alias",
                    String::new(),
                    idx.into(),
                    format!(
                        "Service `{}` writes directly to index `{idx}` instead of its alias ({}).",
                        u.service,
                        aliases.iter().copied().collect::<Vec<_>>().join(", ")
                    ),
                    u.evidence.clone(),
                );
                f.services.push(u.service.clone());
                part.findings.push(f);
            }
        }
    }
    if total_writes > 0 {
        let share = via_alias as f64 / total_writes as f64;
        part.kpis.push(kpi(
            "write_bypasses_alias",
            None,
            share,
            Some((via_alias as f64, total_writes as f64)),
        ));
    }
}

fn check_templates(m: &ElasticsearchModel, part: &mut Part) {
    let targets: Vec<&str> = m
        .artifacts
        .iter()
        .filter(|a| matches!(a.kind.as_str(), "index" | "alias" | "data_stream"))
        .filter_map(|a| a.name.as_deref())
        .chain(m.usages.iter().flat_map(|u| index_parts(&u.index)))
        .collect();
    for a in m.artifacts.iter().filter(|a| a.kind == "index_template") {
        if a.patterns.is_empty() {
            continue;
        }
        let covered = targets.iter().any(|t| search_artifact_covers(a, t));
        if !covered {
            let subj = subject_of(a);
            part.findings.push(finding(
                "template_covers_nothing",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "Index template `{subj}` (patterns: {}) matches no declared index, alias, data stream, or code usage (external writers such as Beats/Logstash are not visible).",
                    a.patterns.join(", ")
                ),
                a.evidence.clone(),
            ));
        }
    }
}

fn check_pipelines(m: &ElasticsearchModel, part: &mut Part) {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for a in &m.artifacts {
        for r in a.references.iter().filter(|r| r.kind == "ingest_pipeline") {
            used.insert(r.name.as_str());
        }
        if let Some(d) = a.detail.as_ref() {
            for k in ["default_pipeline", "final_pipeline"] {
                if let Some(p) = d.settings.get(k) {
                    used.insert(p.as_str());
                }
            }
        }
    }
    for a in m.artifacts.iter().filter(|a| a.kind == "ingest_pipeline") {
        let Some(name) = a.name.as_deref() else {
            continue;
        };
        if !used.contains(name) {
            part.findings.push(finding(
                "unused_pipeline",
                a.scope.clone(),
                name.into(),
                format!(
                    "Ingest pipeline `{name}` is not referenced by any index, template, or pipeline processor (request-level `?pipeline=` parameters are not read)."
                ),
                a.evidence.clone(),
            ));
        }
    }
}
