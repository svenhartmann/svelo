//! Lifecycle settings rules: `zero_replicas` and `refresh_interval_low`.
//! Elastic Cloud Serverless manages replicas automatically, so `zero_replicas` is skipped there
//! (Serverless flags explicit `number_of_replicas` under `serverless_unsupported_setting`).
use super::support::{Part, finding, is_detail_kind, subject_of};
use svelo_core::{
    ElasticsearchModel, SearchQualityConfig, ServiceDiagnostic, parse_es_duration_ms,
};

pub(crate) fn run(
    m: &ElasticsearchModel,
    _diags: &[ServiceDiagnostic],
    cfg: &SearchQualityConfig,
) -> Part {
    let mut part = Part::default();
    let min_ms = parse_es_duration_ms(&cfg.min_refresh_interval);
    for a in m.artifacts.iter().filter(|a| is_detail_kind(&a.kind)) {
        let Some(d) = a.detail.as_ref() else { continue };
        let subj = subject_of(a);
        if a.flavor != "serverless"
            && d.settings.get("number_of_replicas").map(String::as_str) == Some("0")
            && !d.settings.contains_key("auto_expand_replicas")
        {
            part.findings.push(finding(
                "zero_replicas",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "`{subj}` sets `number_of_replicas = 0` without `auto_expand_replicas` (single node loss loses data)."
                ),
                a.evidence.clone(),
            ));
        }
        if let (Some(raw), Some(min)) = (d.settings.get("refresh_interval"), min_ms)
            && let Some(ms) = parse_es_duration_ms(raw)
            && ms < min
        {
            part.findings.push(finding(
                "refresh_interval_low",
                a.scope.clone(),
                subj.clone(),
                format!(
                    "`{subj}` sets `refresh_interval = {raw}`, below threshold {}.",
                    cfg.min_refresh_interval
                ),
                a.evidence.clone(),
            ));
        }
    }
    part
}
