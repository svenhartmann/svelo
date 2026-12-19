//! Mapping limits (`total_fields_limit`, `depth_limit`, `nested_fields_limit`) and
//! `text_without_keyword` KPI. Static lower bounds: dynamic runtime fields are not visible.
use super::support::{Part, finding, is_detail_kind, kpi, subject_of};
use crate::analysis_use::{SearchFieldRole, search_field_role};
use svelo_core::{
    ElasticsearchModel, SearchField, SearchIndexDetail, SearchQualityConfig, ServiceDiagnostic,
};

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    let mut max = [0u64; 4]; // fields, depth, nested, total_text_no_kw
    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        let Some(d) = a.detail.as_ref() else { continue };
        check_artifact(a, d, cfg, &mut max, &mut part);
    }
    if max[0] > 0 {
        part.kpis
            .push(kpi("total_fields_limit", None, max[0] as f64, None));
        part.kpis
            .push(kpi("depth_limit", None, max[1] as f64, None));
        part.kpis
            .push(kpi("nested_fields_limit", None, max[2] as f64, None));
    }
    if max[3] > 0 {
        part.kpis
            .push(kpi("text_without_keyword", None, max[3] as f64, None));
    }
    part
}

fn check_artifact(
    a: &svelo_core::SearchArtifact,
    d: &SearchIndexDetail,
    cfg: &SearchQualityConfig,
    max: &mut [u64; 4],
    part: &mut Part,
) {
    let subj = subject_of(a);
    let fields = d.fields.len() as u64;
    max[0] = max[0].max(fields);
    let limit = declared_field_limit(d).unwrap_or(cfg.total_fields_limit);
    if hits(fields, limit, cfg.limit_ratio) {
        part.findings.push(finding(
            "total_fields_limit",
            a.scope.clone(),
            subj.clone(),
            format!(
                "{fields} statically declared fields reach >= {:.0}% of limit {limit} (lower bound; dynamic fields not counted).",
                cfg.limit_ratio * 100.0
            ),
            a.evidence.clone(),
        ));
    }
    let depth = max_object_depth(&d.fields) as u64;
    max[1] = max[1].max(depth);
    if hits(depth, cfg.depth_limit, cfg.limit_ratio) {
        part.findings.push(finding(
            "depth_limit",
            a.scope.clone(),
            subj.clone(),
            format!(
                "Mapping depth {depth} reaches >= {:.0}% of limit {}.",
                cfg.limit_ratio * 100.0,
                cfg.depth_limit
            ),
            a.evidence.clone(),
        ));
    }
    let nested = d.fields.iter().filter(|f| f.kind == "nested").count() as u64;
    max[2] = max[2].max(nested);
    if hits(nested, cfg.nested_fields_limit, cfg.limit_ratio) {
        part.findings.push(finding(
            "nested_fields_limit",
            a.scope.clone(),
            subj.clone(),
            format!(
                "{nested} nested fields reach >= {:.0}% of limit {}.",
                cfg.limit_ratio * 100.0,
                cfg.nested_fields_limit
            ),
            a.evidence.clone(),
        ));
    }
    let no_kw = text_without_keyword(&d.fields);
    max[3] += no_kw;
    if no_kw > 0 {
        part.kpis
            .push(kpi("text_without_keyword", Some(subj), no_kw as f64, None));
    }
}

fn hits(count: u64, limit: u64, ratio: f64) -> bool {
    limit > 0 && (count as f64) >= (limit as f64) * ratio
}

fn declared_field_limit(d: &SearchIndexDetail) -> Option<u64> {
    d.settings
        .get("mapping.total_fields.limit")
        .or_else(|| d.settings.get("mapping_total_fields_limit"))
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0)
}

/// Elastic depth: root field = 1, child of an object/nested adds 1; multi-fields do not add depth.
fn max_object_depth(fields: &[SearchField]) -> usize {
    let mut best = 0usize;
    for (i, f) in fields.iter().enumerate() {
        let mut depth = 1usize;
        let mut cur = i;
        while let Some(p) = parent_idx(fields, cur) {
            if matches!(fields[p].kind.as_str(), "object" | "nested") {
                depth += 1;
            }
            cur = p;
        }
        if search_field_role(fields, i) == SearchFieldRole::MultiField {
            depth = depth.saturating_sub(0);
        }
        let _ = f;
        best = best.max(depth);
    }
    best
}

fn parent_idx(fields: &[SearchField], i: usize) -> Option<usize> {
    let path = &fields[i].path;
    (0..i)
        .filter(|&j| {
            path.strip_prefix(&fields[j].path)
                .is_some_and(|r| r.starts_with('.'))
        })
        .max_by_key(|&j| fields[j].path.len())
}

fn text_without_keyword(fields: &[SearchField]) -> u64 {
    fields
        .iter()
        .enumerate()
        .filter(|(_, f)| f.kind == "text")
        .filter(|&(i, f)| {
            let prefix = format!("{}.", f.path);
            !fields.iter().enumerate().skip(i + 1).any(|(j, child)| {
                child.path.starts_with(&prefix)
                    && child.kind == "keyword"
                    && search_field_role(fields, j) == SearchFieldRole::MultiField
            })
        })
        .count() as u64
}
