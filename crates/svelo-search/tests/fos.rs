//! FOSElasticaBundle YAML configuration becomes index artifacts (ticket 28).
use std::path::{Path, PathBuf};
use svelo_core::{SearchArtifact, ServiceTopology};
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-classdiagram/28")
}

fn analyze() -> ServiceTopology {
    let root = root();
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(&root, &mut report).expect("discovery");
    // The broken file stands for an unreadable one (too large, symlink, no permission).
    let read = |_: &Path, p: &Path| {
        (!p.ends_with("broken/fos_elastica.yaml"))
            .then(|| std::fs::read_to_string(p).ok())
            .flatten()
    };
    svelo_search::analyze(&root, &discovery, &read, &mut report);
    report
}

fn fos(report: &ServiceTopology) -> Vec<&SearchArtifact> {
    let mut all: Vec<_> = report
        .elasticsearch
        .artifacts
        .iter()
        .filter(|a| a.scope.starts_with("fos:"))
        .collect();
    all.sort_by_key(|a| a.name.clone());
    all
}

#[test]
fn only_indexes_below_the_fos_elastica_root_are_artifacts() {
    let report = analyze();
    let got: Vec<_> = fos(&report)
        .iter()
        .map(|a| {
            format!(
                "{} {} {}",
                a.kind,
                a.name.as_deref().unwrap_or("?"),
                a.scope
            )
        })
        .collect();
    let want = [
        "index base_idx fos:mixed",
        "index catalog fos:config/packages",
        "index cm_idx fos:commented",
        "index custom_idx fos:extra",
        "index dev_only fos:config/packages/dev",
        "index empty_props_idx fos:valid",
        "index flow_idx fos:flow",
        "index flowroot_idx fos:flowroot",
        "index lone_pct_idx fos:valid",
        "index pct_idx fos:valid",
        "index products fos:dup",
        "index proto_idx fos:proto",
        "index shop_v2 fos:config/packages",
        "index tmpl_idx fos:tmpl",
        "index user fos:dup",
    ];
    assert_eq!(
        got, want,
        "lookalikes, test paths, env and parameter names are none"
    );
}

#[test]
fn fields_settings_analysis_and_evidence_of_an_index() {
    let report = analyze();
    let all = fos(&report);
    let a = all
        .iter()
        .find(|a| a.name.as_deref() == Some("catalog"))
        .expect("catalog");
    assert_eq!(a.flavor, "");
    assert!(a.patterns.is_empty() && a.references.is_empty());
    let d = a.detail.as_ref().expect("detail");
    let fields: Vec<_> = d
        .fields
        .iter()
        .map(|f| {
            format!(
                "{} {} {} {} {}",
                f.path,
                f.kind,
                f.analyzer.as_deref().unwrap_or("-"),
                f.search_analyzer.as_deref().unwrap_or("-"),
                f.normalizer.as_deref().unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(
        fields,
        [
            "address object - - -",
            "address.city keyword - - -",
            "name text - - -",
            "name.raw keyword - - -",
            "sku keyword - - lower_norm",
            "title text title_an standard -",
        ]
    );
    assert_eq!(
        d.settings.get("number_of_shards").map(String::as_str),
        Some("3")
    );
    assert_eq!(d.analysis.len(), 1);
    assert_eq!(d.analysis[0].name, "title_an");
    let e = &a.evidence[0];
    assert_eq!(e.file, "config/packages/fos_elastica.yaml");
    assert_eq!(e.line, Some(5));
    assert!(
        e.description.contains("Acme\\Shop\\Entity\\Product"),
        "{}",
        e.description
    );
}

#[test]
fn index_name_wins_over_the_key() {
    let report = analyze();
    let all = fos(&report);
    let a = all
        .iter()
        .find(|a| a.name.as_deref() == Some("shop_v2"))
        .expect("shop_v2");
    assert_eq!(a.address, "config/packages/fos_elastica.yaml:shop_data");
}

#[test]
fn env_and_parameter_names_and_unreadable_files_are_gaps() {
    let report = analyze();
    let mut gaps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| svelo_search::is_elasticsearch_gap(d))
        .map(|d| format!("{}: {}", d.file, d.message))
        .collect();
    gaps.sort();
    let [
        broken,
        env,
        param,
        legacy,
        mixed,
        nonmap,
        nonmap2,
        p_idx,
        a_idx,
        s_idx,
        proto,
        rootstr,
        strentry,
        tmpl,
        whenenv,
    ] = gaps.as_slice()
    else {
        panic!("{gaps:?}")
    };
    assert!(broken.starts_with("broken/fos_elastica.yaml: Definition file could not be read"));
    assert!(env.starts_with("config/packages/fos_elastica.yaml: Index name is not a literal"));
    assert!(env.ends_with("Source line 33."), "{env}");
    assert!(param.ends_with("Source line 37."), "{param}");
    assert!(
        nonmap.starts_with("nonmap/fos_elastica.yaml: Index name is not a literal")
            && nonmap.ends_with("Source line 2."),
        "indexes given as a parameter is a gap: {nonmap}"
    );
    assert!(
        mixed.starts_with("mixed/fos_elastica.yaml: Definition file could not be read"),
        "a when@<env> block next to a root block is a gap too: {mixed}"
    );
    assert!(
        nonmap2.ends_with("Source line 5."),
        "the line is the one under fos_elastica, not doctrine: {nonmap2}"
    );
    for (gap, line) in [(p_idx, 3), (a_idx, 6), (s_idx, 9)] {
        assert!(
            gap.starts_with("params/fos_elastica.yaml: Index name is not a literal")
                && gap.ends_with(&format!("Source line {line}.")),
            "a parameter in settings, properties or a value is a gap, not dropped: {gap}"
        );
    }
    assert!(
        legacy.starts_with("legacy/fos_elastica.yaml: Index name is not a literal")
            && legacy.ends_with("Source line 3."),
        "the <=5 `types` layout is not read, so it is a gap: {legacy}"
    );
    assert!(
        rootstr.starts_with("rootstr/fos_elastica.yaml: Definition file could not be read"),
        "a fos_elastica root that is a parameter is a gap: {rootstr}"
    );
    assert!(
        strentry.starts_with("strentry/fos_elastica.yaml: Index name is not a literal")
            && strentry.ends_with("Source line 3."),
        "an index entry that is a parameter is a gap: {strentry}"
    );
    for (gap, dir, line) in [(proto, "proto", 2), (tmpl, "tmpl", 2)] {
        assert!(
            gap.starts_with(&format!(
                "{dir}/fos_elastica.yaml: Definition file could not be read"
            )) && gap.ends_with(&format!("Source line {line}.")),
            "index_templates and index_prototype are not read, so they are a gap: {gap}"
        );
    }
    assert!(
        whenenv.starts_with("whenenv/fos_elastica.yaml: Definition file could not be read"),
        "when@<env> blocks are not read, so they are a gap: {whenenv}"
    );
    assert!(!report.complete);
}

#[test]
fn evidence_line_is_the_index_key_not_an_earlier_equal_key() {
    let report = analyze();
    let all = fos(&report);
    let user = all
        .iter()
        .find(|a| a.name.as_deref() == Some("user"))
        .expect("user");
    assert_eq!(user.evidence[0].line, Some(9), "not doctrine or a property");
}

#[test]
fn evidence_line_survives_trailing_comments() {
    let report = analyze();
    let all = fos(&report);
    let cm = all
        .iter()
        .find(|a| a.name.as_deref() == Some("cm_idx"))
        .expect("cm_idx");
    assert_eq!(cm.evidence[0].line, Some(3));
}

#[test]
fn flow_style_indexes_use_the_indexes_line_as_evidence() {
    let report = analyze();
    let all = fos(&report);
    let flow = all
        .iter()
        .find(|a| a.name.as_deref() == Some("flow_idx"))
        .expect("flow_idx");
    assert_eq!(flow.evidence[0].line, Some(2));
}

#[test]
fn null_properties_and_escaped_percent_are_literal_indexes() {
    let report = analyze();
    let all = fos(&report);
    for name in ["empty_props_idx", "pct_idx"] {
        assert!(
            all.iter().any(|a| a.name.as_deref() == Some(name)),
            "{name} is literal (null mapping, `%%` escape) and must be an artifact"
        );
    }
}

#[test]
fn flow_style_root_uses_the_root_line_as_evidence() {
    let report = analyze();
    let all = fos(&report);
    let a = all
        .iter()
        .find(|a| a.name.as_deref() == Some("flowroot_idx"))
        .expect("flowroot_idx");
    assert_eq!(a.evidence[0].line, Some(1));
}
