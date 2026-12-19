//! Elastic Cloud Serverless compatibility rules:
//! - `serverless_unsupported_setting`: `number_of_replicas`, `auto_expand_replicas`,
//!   `routing.allocation.*`, `synonyms_path` (no node filesystem), `join` field type.
//! - `serverless_unsupported_artifact`: `ilm_policy`, `watch`, `snapshot_lifecycle` in a
//!   Serverless scope.
//! - `serverless_timestamp_alias`: `@timestamp` mapped as `alias` instead of concrete `date`.
use super::support::{Part, finding, is_detail_kind, subject_of};
use crate::synonyms::synonym_filters;
use std::collections::BTreeSet;
use svelo_core::{ElasticsearchModel, SearchArtifact, SearchQualityConfig, ServiceDiagnostic};

const UNSUPPORTED_ARTIFACTS: [&str; 3] = ["ilm_policy", "watch", "snapshot_lifecycle"];

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    _cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    let serverless_scopes: BTreeSet<&str> = m
        .artifacts
        .iter()
        .filter(|a| a.flavor == "serverless")
        .map(|a| a.scope.as_str())
        .collect();
    if serverless_scopes.is_empty() {
        return part;
    }
    for a in &m.artifacts {
        if a.flavor != "serverless" && !serverless_scopes.contains(a.scope.as_str()) {
            continue;
        }
        check_artifact(a, &mut part);
    }
    part
}

fn check_artifact(a: &SearchArtifact, part: &mut Part) {
    let subj = subject_of(a);
    if UNSUPPORTED_ARTIFACTS.contains(&a.kind.as_str()) {
        part.findings.push(finding(
            "serverless_unsupported_artifact",
            a.scope.clone(),
            subj.clone(),
            format!(
                "`{}` `{subj}` is not supported in Elastic Cloud Serverless (retention and alerting are managed by Serverless).",
                a.kind
            ),
            a.evidence.clone(),
        ));
        return;
    }
    if !is_detail_kind(&a.kind) {
        return;
    }
    if let Some(d) = a.detail.as_ref() {
        check_detail(a, d, &subj, part);
    }
}

fn check_detail(
    a: &SearchArtifact,
    d: &svelo_core::SearchIndexDetail,
    subj: &str,
    part: &mut Part,
) {
    for key in d.settings.keys().filter(|k| is_unsupported_setting(k)) {
        part.findings.push(finding(
            "serverless_unsupported_setting",
            a.scope.clone(),
            format!("{subj}:{key}"),
            format!(
                "Setting `{key}` on `{subj}` is managed or disallowed in Elastic Cloud Serverless."
            ),
            a.evidence.clone(),
        ));
    }
    for sf in synonym_filters(d)
        .into_iter()
        .filter(|s| s.synonyms_path.is_some())
    {
        part.findings.push(finding(
            "serverless_unsupported_setting",
            a.scope.clone(),
            format!("{subj}:synonyms_path/{}", sf.name),
            format!(
                "Filter `{}` on `{subj}` uses `synonyms_path`, which is unavailable in Elastic Cloud Serverless (use the Synonyms API `synonyms_set`).",
                sf.name
            ),
            a.evidence.clone(),
        ));
    }
    for f in &d.fields {
        if f.kind == "join" {
            part.findings.push(finding(
                "serverless_unsupported_setting",
                a.scope.clone(),
                format!("{subj}:{}", f.path),
                format!(
                    "Field `{}` on `{subj}` has type `join`, which is not supported in Elastic Cloud Serverless.",
                    f.path
                ),
                a.evidence.clone(),
            ));
        }
        if f.path == "@timestamp" && f.kind == "alias" {
            part.findings.push(finding(
                "serverless_timestamp_alias",
                a.scope.clone(),
                subj.into(),
                format!(
                    "`@timestamp` on `{subj}` is a field `alias`; Elastic Cloud Serverless requires a concrete `date` field for time-series optimization."
                ),
                a.evidence.clone(),
            ));
        }
    }
}

fn is_unsupported_setting(key: &str) -> bool {
    matches!(key, "number_of_replicas" | "auto_expand_replicas")
        || key.starts_with("routing.allocation.")
        || key.starts_with("routing_allocation_")
}
