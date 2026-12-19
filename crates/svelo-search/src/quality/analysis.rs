//! Analysis quality rules: `analysis_drift` (same kind + name with different definitions)
//! and `unused_analysis` (declared building block with zero users). Plugin names stay neutral.
use super::support::{Part, finding, is_detail_kind, subject_of};
use crate::analysis_use::search_analysis_users;
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{ElasticsearchModel, SearchQualityConfig, ServiceDiagnostic, ServiceEvidence};

type DefVariants<'a> = BTreeMap<&'a str, (Vec<String>, Vec<ServiceEvidence>)>;

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    let mut defs: BTreeMap<(&str, &str), DefVariants<'_>> = BTreeMap::new();

    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        let Some(d) = a.detail.as_ref() else { continue };
        let owner = subject_of(a);
        for an in &d.analysis {
            let entry = defs
                .entry((an.kind.as_str(), an.name.as_str()))
                .or_default()
                .entry(an.definition.as_str())
                .or_default();
            if !entry.0.contains(&owner) {
                entry.0.push(owner.clone());
            }
            entry.1.extend(a.evidence.iter().cloned());
        }
        check_unused(a, d, &owner, &mut part);
    }

    for ((kind, name), variants) in defs {
        if variants.len() < 2 {
            continue;
        }
        let owners: BTreeSet<String> = variants.values().flat_map(|(o, _)| o.clone()).collect();
        let evidence: Vec<ServiceEvidence> = variants
            .values()
            .flat_map(|(_, ev)| ev.iter().take(1).cloned())
            .collect();
        part.findings.push(finding(
            "analysis_drift",
            String::new(),
            format!("{kind}/{name}"),
            format!(
                "Analysis {kind} `{name}` has {} different definitions across {} owners ({}).",
                variants.len(),
                owners.len(),
                owners.into_iter().collect::<Vec<_>>().join(", ")
            ),
            evidence,
        ));
    }
    part
}

fn check_unused(
    a: &svelo_core::SearchArtifact,
    d: &svelo_core::SearchIndexDetail,
    owner: &str,
    part: &mut Part,
) {
    for u in search_analysis_users(d) {
        if !u.users.is_empty() {
            continue;
        }
        part.findings.push(finding(
            "unused_analysis",
            a.scope.clone(),
            format!("{owner}:{}/{}", u.kind, u.name),
            format!(
                "Declared {} `{}` on `{owner}` has no static user (query-time analyzer parameters are not read).",
                u.kind, u.name
            ),
            a.evidence.clone(),
        ));
    }
}
