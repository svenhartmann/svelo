//! TypeScript/JavaScript client calls with object literals become artifacts (ticket 26).
use std::path::{Path, PathBuf};
use svelo_core::{SearchArtifact, ServiceTopology};
use svelo_flow_common::support::Discovery;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/es-classdiagram/26")
}

fn analyze() -> ServiceTopology {
    analyze_with(&[])
}

/// With `services` registered, a service owns the files below its directory.
fn analyze_with(services: &[&str]) -> ServiceTopology {
    let root = root();
    let mut report = ServiceTopology::default();
    for dir in services {
        report.services.push(svelo_core::Service {
            id: (*dir).into(),
            name: (*dir).into(),
            compose_file: String::new(),
            build_context: Some((*dir).into()),
            networks: vec![],
            profiles: vec![],
            project: None,
        });
    }
    let discovery = Discovery::new(&root, &mut report).expect("discovery");
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    svelo_search::analyze(&root, &discovery, &read, &mut report);
    report
}

fn ts(report: &ServiceTopology) -> Vec<&SearchArtifact> {
    let mut all: Vec<_> = report
        .elasticsearch
        .artifacts
        .iter()
        .filter(|a| a.scope.starts_with("ts:"))
        .collect();
    all.sort_by_key(|a| a.name.clone());
    all
}

fn named<'a>(report: &'a ServiceTopology, name: &str) -> &'a SearchArtifact {
    ts(report)
        .into_iter()
        .find(|a| a.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no artifact {name}"))
}

fn gaps(report: &ServiceTopology) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .filter(|d| svelo_search::is_elasticsearch_gap(d))
        .map(|d| format!("{}: {}", d.file, d.message))
        .collect()
}

#[test]
fn client_calls_become_artifacts_and_lookalikes_do_not() {
    let report = analyze();
    let got: Vec<String> = ts(&report)
        .iter()
        .map(|a| {
            format!(
                "{} {} {} [{}]",
                a.kind,
                a.name.as_deref().unwrap_or("?"),
                a.scope,
                a.flavor
            )
        })
        .collect();
    let want = [
        "index asi-v1 ts:shop []",
        "index body-call-v1 ts:shop []",
        "index body-var-v1 ts:shop []",
        "index bodyconst-v1 ts:shop []",
        "index bomb-v1 ts:shop []",
        "index calls-v1 ts:shop []",
        "index consts-v1 ts:shop []",
        "index deep-v1 ts:shop []",
        "index esc-v1 ts:shop []",
        "index exp-v1 ts:shop []",
        "index late-v1 ts:shop []",
        "index legacy-v1 ts:shop []",
        "component_template logs-base ts:shop []",
        "ilm_policy logs-ilm ts:shop []",
        "ingest_pipeline logs-pipe ts:shop []",
        "index_template logs-tpl ts:shop []",
        "index orders-v1 ts:shop []",
        "index os-v1 ts:search [opensearch]",
        "index p1 ts:shop []",
        "index p3 ts:shop []",
        "index partial-v1 ts:shop []",
        "index sbomb-v1 ts:shop []",
        "index self-v1 ts:shop []",
        "index shadow-param-v1 ts:shop []",
        "index shadow-v1 ts:shop []",
        "index umlaut-v1 ts:shop []",
    ];
    assert_eq!(
        got, want,
        "lookalikes, foreign clients and test files must not match"
    );
}

fn fields(a: &SearchArtifact) -> Vec<String> {
    let d = a.detail.as_ref().expect("detail");
    d.fields
        .iter()
        .map(|f| {
            format!(
                "{}:{}:{}",
                f.path,
                f.kind,
                f.analyzer.as_deref().unwrap_or("")
            )
        })
        .collect()
}

#[test]
fn client_8_top_level_and_client_7_body_give_detail_with_evidence() {
    let report = analyze();
    let a = named(&report, "orders-v1");
    assert_eq!(fields(a), ["sku:keyword:", "title:text:standard"]);
    let d = a.detail.as_ref().unwrap();
    assert_eq!(d.settings["number_of_shards"], "2");
    assert_eq!(d.settings["refresh_interval"], "5s");
    assert_eq!(a.address, "shop/src/setup.ts:6");
    assert_eq!(a.evidence[0].file, "shop/src/setup.ts");
    assert_eq!(a.evidence[0].line, Some(6));
    let legacy = named(&report, "legacy-v1");
    assert_eq!(fields(legacy), ["name:text:"]);
    assert_eq!(
        legacy.detail.as_ref().unwrap().settings["number_of_shards"],
        "1"
    );
    let os = named(&report, "os-v1");
    assert_eq!(
        os.detail.as_ref().unwrap().settings["number_of_shards"],
        "3"
    );
}

#[test]
fn templates_policies_pipelines_and_mappings() {
    let report = analyze();
    let t = named(&report, "logs-tpl");
    assert_eq!(t.patterns, ["logs-*"]);
    assert_eq!(t.references.len(), 1);
    assert_eq!(t.references[0].name, "logs-base");
    assert_eq!(
        t.detail.as_ref().unwrap().settings["number_of_replicas"],
        "1"
    );
    assert_eq!(fields(named(&report, "logs-base")), ["ts:date:"]);
    assert_eq!(fields(named(&report, "late-v1")), ["extra:keyword:"]);
}

#[test]
fn module_constants_resolve_and_non_literals_are_gaps_per_attribute() {
    let report = analyze();
    let c = named(&report, "consts-v1");
    assert_eq!(fields(c), ["code:keyword:"]);
    assert_eq!(
        c.detail.as_ref().unwrap().settings["number_of_replicas"],
        "0"
    );
    let p = named(&report, "partial-v1");
    assert_eq!(fields(p), ["id:keyword:"]);
    assert!(
        p.detail.as_ref().unwrap().settings.is_empty(),
        "spread: all or nothing"
    );
    assert!(named(&report, "calls-v1").detail.is_none());
    let got = gaps(&report);
    let has = |needle: &str| got.iter().any(|g| g.contains(needle));
    assert!(
        has("shop/src/consts.ts:11: ") && has("not read: settings."),
        "{got:?}"
    );
    assert!(
        has("shop/src/consts.ts:16: ") && has("not read: mappings."),
        "{got:?}"
    );
    assert!(
        has("shop/src/consts.ts: Index name is not a literal"),
        "{got:?}"
    );
    assert!(
        !got.iter()
            .any(|g| g.contains("lookalike") || g.contains("noimport")),
        "{got:?}"
    );
}

#[test]
fn hostile_literals_are_gaps_not_crashes_or_wrong_values() {
    let report = analyze();
    let got = gaps(&report);
    let gap = |name: &str| {
        let a = named(&report, name);
        assert_eq!(
            a.detail.as_ref().unwrap().settings["number_of_shards"],
            "1",
            "the literal settings of {name} stay"
        );
        assert!(a.detail.as_ref().unwrap().fields.is_empty(), "{name}");
        let at = format!("shop/src/hostile.ts:{}: ", a.evidence[0].line.unwrap());
        assert!(
            got.iter()
                .any(|g| g.contains(&at) && g.contains("not read: mappings.")),
            "{name}: {got:?}"
        );
    };
    gap("self-v1");
    gap("deep-v1");
    gap("esc-v1");
}

#[test]
fn non_ascii_text_in_a_skipped_member_is_a_gap_not_a_panic() {
    let report = analyze();
    let a = named(&report, "umlaut-v1");
    assert_eq!(a.detail.as_ref().unwrap().fields.len(), 1);
    let at = format!("shop/src/nonascii.ts:{}: ", a.evidence[0].line.unwrap());
    assert!(
        gaps(&report)
            .iter()
            .any(|g| g.contains(&at) && g.contains("not read: settings")),
        "{:?}",
        gaps(&report)
    );
}

#[test]
fn a_constant_referenced_many_times_is_a_gap_not_a_memory_bomb() {
    let report = analyze();
    let a = named(&report, "bomb-v1");
    assert_eq!(a.detail.as_ref().unwrap().fields.len(), 1);
    let at = format!("shop/src/bomb.ts:{}: ", a.evidence[0].line.unwrap());
    assert!(
        gaps(&report)
            .iter()
            .any(|g| g.contains(&at) && g.contains("not read: settings")),
        "{:?}",
        gaps(&report)
    );
}

#[test]
fn a_long_string_constant_referenced_many_times_is_a_gap() {
    let report = analyze();
    let a = named(&report, "sbomb-v1");
    let at = format!("shop/src/sbomb.ts:{}: ", a.evidence[0].line.unwrap());
    assert!(
        gaps(&report)
            .iter()
            .any(|g| g.contains(&at) && g.contains("not read: settings")),
        "{:?}",
        gaps(&report)
    );
}

#[test]
fn constants_without_a_trailing_semicolon_resolve() {
    let report = analyze();
    let a = named(&report, "asi-v1");
    assert_eq!(fields(a), ["a:text:"]);
}

#[test]
fn a_client_7_body_that_is_not_an_object_literal_is_a_gap() {
    let report = analyze();
    for name in ["body-var-v1", "body-call-v1"] {
        let a = named(&report, name);
        let at = format!("shop/src/bodyvar.ts:{}: ", a.evidence[0].line.unwrap());
        assert!(
            gaps(&report)
                .iter()
                .any(|g| g.contains(&at) && g.contains("not read: body")),
            "{name}: {:?}",
            gaps(&report)
        );
    }
}

#[test]
fn a_backslash_as_the_last_byte_of_a_skipped_member_is_a_gap_not_a_panic() {
    // The call never closes, so there is no artifact; the reader must neither panic nor stay silent.
    let report = analyze();
    let arts = &report.elasticsearch.artifacts;
    assert!(
        !arts.iter().any(|a| a.name.as_deref() == Some("eof-v1")),
        "{arts:?}"
    );
    let g = gaps(&report);
    assert!(
        g.iter()
            .any(|g| g.starts_with("shop/src/eofescape.ts: ") && g.contains("Source line 5.")),
        "{g:?}"
    );
}

#[test]
fn a_client_7_body_that_is_a_module_constant_is_lifted() {
    let report = analyze();
    assert_eq!(fields(named(&report, "bodyconst-v1")), ["title:text:"]);
}

#[test]
fn a_name_that_is_also_bound_in_a_function_is_a_gap_not_the_top_level_value() {
    let report = analyze();
    for name in ["shadow-v1", "shadow-param-v1"] {
        let a = named(&report, name);
        assert!(a.detail.is_none(), "{name}: {:?}", a.detail);
        let at = format!("shop/src/shadow.ts:{}: ", a.evidence[0].line.unwrap());
        assert!(
            gaps(&report)
                .iter()
                .any(|g| g.contains(&at) && g.contains("not read: settings")),
            "{name}: {:?}",
            gaps(&report)
        );
    }
}

#[test]
fn an_exported_top_level_constant_is_not_shadowed_by_itself() {
    let report = analyze();
    let a = named(&report, "exp-v1");
    let d = a.detail.as_ref().expect("detail");
    assert_eq!(d.settings["number_of_shards"], "2");
    assert!(
        !gaps(&report).iter().any(|g| g.contains("exported.ts")),
        "{:?}",
        gaps(&report)
    );
}

fn time_pair(small_src: String, large_src: String) -> (f64, f64) {
    let prep = |src: String| {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.ts"), src).unwrap();
        let mut report = ServiceTopology::default();
        let discovery = Discovery::new(dir.path(), &mut report).expect("discovery");
        (dir, discovery)
    };
    let (s_dir, s_disc) = prep(small_src);
    let (l_dir, l_disc) = prep(large_src);
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            let mut report = ServiceTopology::default();
            svelo_search::analyze(s_dir.path(), &s_disc, &read, &mut report);
        },
        || {
            let mut report = ServiceTopology::default();
            svelo_search::analyze(l_dir.path(), &l_disc, &read, &mut report);
        },
    )
}

#[test]
fn package_mentions_in_comments_do_not_scan_quadratically() {
    let build = |lines: usize| {
        "import { Client } from '@elastic/elasticsearch';\n".to_owned()
            + &"// @elastic/elasticsearch\n".repeat(lines)
    };
    let (small, large) = time_pair(build(12_000), build(48_000));
    // 4x the input: linear is about 4x, quadratic about 16x.
    assert!(small >= 0.02, "small run too short for a ratio: {small}s");
    assert!(large / small < 8.0, "{small}s -> {large}s");
}

#[test]
fn an_unread_body_constant_is_never_silent() {
    let report = analyze_with(&["shop"]);
    for file in ["probe_const_body", "probe_factory_body", "probe_param_body"] {
        let at = format!("shop/src/{file}.ts");
        assert!(
            gaps(&report).iter().any(|g| g.contains(&at)),
            "{file}: {:?}",
            gaps(&report)
        );
    }
}

#[test]
fn many_references_to_a_huge_constant_share_one_budget_per_file() {
    let build = |calls: usize| {
        let mut text = "import { Client } from '@elastic/elasticsearch';\n".to_owned()
            + "const client = new Client({ node: 'http://localhost:9200' });\n"
            + &format!("const BIG = [{}];\n", "0,".repeat(20_000));
        for i in 0..calls {
            text += &format!("client.indices.create({{ index: 'i{i}', settings: BIG }});\n");
        }
        text
    };
    let (small, large) = time_pair(build(100), build(400));
    // 4x the calls: one budget per file stays flat, a budget per call grows about 4x.
    assert!(small >= 0.02, "small run too short for a ratio: {small}s");
    assert!(large / small < 2.0, "{small}s -> {large}s");
}

#[test]
fn an_exhausted_file_budget_keeps_later_calls_literal_names() {
    let root = std::env::temp_dir().join(format!("svelo-26-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut text = "import { Client } from '@elastic/elasticsearch';\n".to_owned()
        + "const client = new Client({ node: 'http://localhost:9200' });\n"
        + &format!("const BIG = [{}];\n", "0,".repeat(49_500));
    for i in 0..5 {
        text += &format!("client.indices.create({{ index: 'b{i}', settings: BIG }});\n");
    }
    std::fs::write(root.join("a.ts"), text).unwrap();
    let mut report = ServiceTopology::default();
    let discovery = Discovery::new(&root, &mut report).expect("discovery");
    let read = |_: &Path, p: &Path| std::fs::read_to_string(p).ok();
    svelo_search::analyze(&root, &discovery, &read, &mut report);
    std::fs::remove_dir_all(&root).unwrap();
    let names: Vec<_> = ts(&report).iter().filter_map(|a| a.name.clone()).collect();
    assert_eq!(names, ["b0", "b1", "b2", "b3", "b4"], "{:?}", gaps(&report));
    let all = gaps(&report);
    assert!(
        !all.iter()
            .any(|g| g.contains("Index name is not a literal")),
        "{all:?}"
    );
    assert!(
        all.iter().any(|g| g.contains("not read: settings")),
        "{all:?}"
    );
}

#[test]
fn an_unowned_let_body_constant_is_a_gap_at_its_call() {
    let report = analyze();
    assert!(
        gaps(&report)
            .iter()
            .any(|g| g.contains("shop/src/probe_const_body.ts:7: ")),
        "{:?}",
        gaps(&report)
    );
}

#[test]
fn nested_client_calls_do_not_scan_quadratically() {
    let build = |depth: usize| {
        let mut text = "import { Client } from '@elastic/elasticsearch';\nconst client = new Client({ node: 'http://localhost:9200' });\n".to_owned();
        text += &"client.indices.create({ index: 'n', x: ".repeat(depth);
        text += "1";
        text += &" });".repeat(depth);
        text
    };
    let (small, large) = time_pair(build(2_000), build(8_000));
    // 4x the depth: linear is about 4x, quadratic about 16x.
    assert!(small >= 0.02, "small run too short for a ratio: {small}s");
    assert!(large / small < 8.0, "{small}s -> {large}s");
}
