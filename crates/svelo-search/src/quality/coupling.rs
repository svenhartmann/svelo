//! Existing ES findings bridge + coupling & readability KPIs
//! (`reader_fan_in`, `cross_project_access`, `readable_share`, `shared_write_index`).
use super::support::{Part, is_detail_kind, kpi};
use crate::findings::{index_parts, is_detail_gap};
use std::collections::{BTreeMap, BTreeSet};
use svelo_core::{
    ElasticsearchModel, SearchQualityConfig, SearchQualityFinding, ServiceDiagnostic,
};

pub(crate) fn run(
    m: &ElasticsearchModel,
    diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    bridge_existing(m, &mut part);
    fan_in_kpis(m, &mut part);
    cross_project_kpi(m, &mut part);
    readable_share_kpi(m, diags, &mut part);
    part
}

fn bridge_existing(m: &ElasticsearchModel, part: &mut Part) {
    for f in &m.findings {
        let msg = match f.kind.as_str() {
            "undeclared_index" => format!(
                "Index `{}` is used by {} but not declared.",
                f.subject,
                f.services.join(", ")
            ),
            "uncovered_pattern" => {
                format!(
                    "Data view pattern `{}` matches no declared index or template.",
                    f.subject
                )
            }
            "alert_undeclared_index" => {
                format!(
                    "Alerting rule targets undeclared index pattern `{}`.",
                    f.subject
                )
            }
            "undeclared_pipeline" => {
                format!(
                    "Referenced ingest pipeline `{}` is not declared.",
                    f.subject
                )
            }
            "shared_write_index" => format!(
                "Index `{}` is written by {} services ({}).",
                f.subject,
                f.services.len(),
                f.services.join(", ")
            ),
            _ => continue,
        };
        part.findings.push(SearchQualityFinding {
            rule: f.kind.clone(),
            scope: String::new(),
            subject: f.subject.clone(),
            message: msg,
            evidence: f.evidence.clone(),
            services: f.services.clone(),
            diff: Vec::new(),
        });
    }
}

fn fan_in_kpis(m: &ElasticsearchModel, part: &mut Part) {
    let mut readers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut writers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for u in &m.usages {
        for idx in index_parts(&u.index) {
            match u.access.as_str() {
                "read" => {
                    readers.entry(idx).or_default().insert(u.service.as_str());
                }
                "write" => {
                    writers.entry(idx).or_default().insert(u.service.as_str());
                }
                _ => {}
            }
        }
    }
    if let Some(max_r) = readers.values().map(BTreeSet::len).max() {
        part.kpis
            .push(kpi("reader_fan_in", None, max_r as f64, None));
    }
    if let Some(max_w) = writers.values().map(BTreeSet::len).max() {
        part.kpis
            .push(kpi("shared_write_index", None, max_w as f64, None));
    }
}

fn cross_project_kpi(m: &ElasticsearchModel, part: &mut Part) {
    if m.projects.len() < 2 {
        return;
    }
    let primary = m.primary().unwrap_or_default();
    let mut cross = 0u64;
    for u in &m.usages {
        let svc_proj = u
            .service
            .split_once(':')
            .map(|(p, _)| p)
            .filter(|p| m.projects.iter().any(|x| x == p))
            .unwrap_or(primary);
        let matches_foreign = m.artifacts.iter().any(|a| {
            a.name
                .as_deref()
                .is_some_and(|n| index_parts(&u.index).any(|p| p == n))
                && !a.origins.is_empty()
                && !a.origins.iter().any(|o| o == svc_proj)
        });
        cross += u64::from(matches_foreign);
    }
    part.kpis
        .push(kpi("cross_project_access", None, cross as f64, None));
}

fn readable_share_kpi(m: &ElasticsearchModel, diags: &[ServiceDiagnostic], part: &mut Part) {
    let mut read = 0u64;
    let mut unread = 0u64;
    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        if a.detail.is_some() {
            read += 1;
        } else if diags.iter().any(|d| is_detail_gap(d, &a.address)) {
            unread += 1;
        }
    }
    let denom = read + unread;
    if denom > 0 {
        part.kpis.push(kpi(
            "readable_share",
            None,
            read as f64 / denom as f64,
            Some((read as f64, denom as f64)),
        ));
    }
}
