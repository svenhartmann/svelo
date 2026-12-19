//! Elastic Cloud Serverless (`ec_*_project`), Elastic Cloud Hosted (`ec_deployment`),
//! AWS OpenSearch Serverless (`aws_opensearchserverless_collection`), and extra
//! `elasticstack_elasticsearch_{data_stream,synonyms_set}` resources.
use super::terraform_eval::string;
use super::terraform_scope::Scope;
use crate::context::{Reader, SearchContext, SourceOutput};
use crate::findings::{EsGap, es_gap};
use hcl_edit::structure::Body;
use std::path::Path;
use svelo_core::{SearchArtifact, SearchIndexDetail, ServiceTopology};
use svelo_terraform::hcl::{attr, literal};
use svelo_terraform::module::Resource;

const NOTE: &str =
    "Declared cloud search resource read statically; no terraform run, state or cluster access.";

/// Resource type, artifact kind, flavor, name attribute, project type label, and scalar settings.
struct Spec {
    resource: &'static str,
    kind: &'static str,
    flavor: &'static str,
    name_key: &'static str,
    project_type: &'static str,
    settings: &'static [&'static str],
}

const SPECS: &[Spec] = &[
    Spec {
        resource: "ec_elasticsearch_project",
        kind: "cloud_project",
        flavor: "serverless",
        name_key: "name",
        project_type: "elasticsearch",
        settings: &["region_id", "optimized_for", "alias"],
    },
    Spec {
        resource: "ec_observability_project",
        kind: "cloud_project",
        flavor: "serverless",
        name_key: "name",
        project_type: "observability",
        settings: &["region_id", "alias"],
    },
    Spec {
        resource: "ec_security_project",
        kind: "cloud_project",
        flavor: "serverless",
        name_key: "name",
        project_type: "security",
        settings: &["region_id", "alias"],
    },
    Spec {
        resource: "ec_deployment",
        kind: "cloud_deployment",
        flavor: "",
        name_key: "name",
        project_type: "",
        settings: &["region", "version", "deployment_template_id", "alias"],
    },
    Spec {
        resource: "aws_opensearchserverless_collection",
        kind: "cloud_project",
        flavor: "opensearch",
        name_key: "name",
        project_type: "serverless",
        settings: &["type", "description", "standby_replicas"],
    },
    Spec {
        resource: "elasticstack_elasticsearch_data_stream",
        kind: "data_stream",
        flavor: "",
        name_key: "name",
        project_type: "",
        settings: &[],
    },
    Spec {
        resource: "elasticstack_elasticsearch_synonyms_set",
        kind: "synonyms_set",
        flavor: "",
        name_key: "name",
        project_type: "",
        settings: &[],
    },
];

pub(crate) fn extract_with(ctx: &SearchContext) -> SourceOutput {
    let mut scratch = ServiceTopology::default();
    svelo_terraform::module::walk(
        ctx.root,
        ctx.discovery,
        &mut scratch,
        ctx.read,
        &mut |report, scope, resources| augment(report, scope, resources, (ctx.root, ctx.read)),
    );
    SourceOutput::from_scratch(scratch)
}

fn augment(
    report: &mut ServiceTopology,
    scope: &str,
    resources: &[Resource],
    files: (&Path, &Reader),
) {
    for r in resources {
        let Some(spec) = SPECS.iter().find(|s| s.resource == r.kind) else {
            continue;
        };
        let artifact = read_resource(report, scope, r, spec, files);
        report.elasticsearch.artifacts.push(artifact);
    }
}

fn read_resource(
    report: &mut ServiceTopology,
    scope: &str,
    r: &Resource,
    spec: &Spec,
    files: (&Path, &Reader),
) -> SearchArtifact {
    let body = &r.block.body;
    let tf_scope = Scope::of(r, files.0, files.1);
    let name = match attr(body, spec.name_key) {
        Some(e) => match string(e, &tf_scope) {
            Some(n) => Some(n),
            None => {
                let what = format!("the {} name", spec.kind);
                es_gap(
                    report,
                    EsGap::NotLiteral,
                    &r.file.path,
                    None,
                    &[&r.address, &what],
                );
                None
            }
        },
        None => Some(r.name.to_owned()),
    };
    let detail = read_detail(body, spec, &tf_scope);
    SearchArtifact {
        flavor: spec.flavor.into(),
        kind: spec.kind.into(),
        name,
        address: r.address.clone(),
        scope: scope.into(),
        patterns: vec![],
        references: vec![],
        evidence: vec![r.evidence(r.line(), "", NOTE)],
        origins: vec![],
        detail: (detail != SearchIndexDetail::default()).then_some(detail),
    }
}

fn read_detail(body: &Body, spec: &Spec, ctx: &Scope) -> SearchIndexDetail {
    let mut d = SearchIndexDetail::default();
    if !spec.project_type.is_empty() {
        d.settings
            .insert("project_type".into(), spec.project_type.into());
    }
    for key in spec.settings {
        if let Some(val) = attr(body, key).and_then(|e| string(e, ctx).or_else(|| literal(e))) {
            d.settings.insert((*key).into(), val);
        }
    }
    if spec.kind == "synonyms_set" {
        read_synonym_blocks(body, &mut d);
    }
    d
}

fn read_synonym_blocks(body: &Body, d: &mut SearchIndexDetail) {
    let mut count = 0usize;
    let mut multi = 0usize;
    for b in body.get_blocks("synonyms_set") {
        let Some(raw) = attr(&b.body, "synonyms").and_then(literal) else {
            continue;
        };
        let id = attr(&b.body, "id").and_then(literal);
        let Some(rule) = crate::synonyms::parse_rule(id, &raw) else {
            continue;
        };
        count += 1;
        multi += usize::from(rule.multi_word);
        if count <= 50 {
            let k = rule
                .id
                .as_deref()
                .map(|id| format!("rule.{id}"))
                .unwrap_or_else(|| format!("rule.{count}"));
            d.declared.insert(k, rule.text);
        }
    }
    if count > 0 {
        d.settings.insert("rule_count".into(), count.to_string());
    }
    if multi > 0 {
        d.settings
            .insert("multi_word_rules".into(), multi.to_string());
    }
}
