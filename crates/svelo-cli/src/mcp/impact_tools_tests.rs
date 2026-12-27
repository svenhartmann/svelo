//! Unit tests for Ticket 08: MCP `impact_analysis` (4-KiB budget, omissions,
//! stale revision, root/symlink confinement) and opt-in `change_context` link.
use crate::mcp::change_context_tools::{ChangeContextParams, context_value};
use crate::mcp::impact_tools::{
    ImpactAnalysisParams, build_records, impact_value, resolve_roots, validate,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use svelo_engine::core::{
    EdgeProvenance, IMPACT_SCHEMA_VERSION, ImpactCoverage, ImpactDirection, ImpactEdge,
    ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind, ImpactLayer, ImpactNode,
    ImpactNodeKind, ImpactQueryDirection, ImpactReport, ImpactSelection, ImpactSummary,
};
use svelo_engine::{ChangeContextOptions, build_change_context_with_impact};

fn sample_nodes(extra_nodes: usize) -> Vec<ImpactNode> {
    let mk = |id: String,
              kind: ImpactNodeKind,
              label: String,
              depth: usize,
              dir: ImpactDirection,
              file: String| {
        ImpactNode {
            id,
            kind,
            layer: kind.default_layer(),
            label,
            depth,
            direction: dir,
            project: None,
            file: Some(file),
            line: Some(10),
            metadata: BTreeMap::new(),
        }
    };
    let mut nodes = vec![
        mk(
            "table:orders".into(),
            ImpactNodeKind::Table,
            "orders".into(),
            0,
            ImpactDirection::Seed,
            "db/schema.sql".into(),
        ),
        mk(
            "file:src/orders.ts".into(),
            ImpactNodeKind::File,
            "src/orders.ts".into(),
            1,
            ImpactDirection::Downstream,
            "src/orders.ts".into(),
        ),
    ];
    for i in 0..extra_nodes {
        nodes.push(mk(
            format!("screen:s{i}"),
            ImpactNodeKind::Screen,
            format!("Screen {i}"),
            2,
            ImpactDirection::Downstream,
            format!("web/Screen{i}.tsx"),
        ));
    }
    nodes
}

fn sample_report(extra_nodes: usize, huge_msg: Option<&str>) -> ImpactReport {
    let mut report = ImpactReport {
        schema_version: IMPACT_SCHEMA_VERSION,
        revision: "b".repeat(64),
        projects: vec![],
        selection: ImpactSelection {
            requested: vec!["table:orders".into()],
            resolved: vec!["table:orders".into()],
            base: None,
            base_commit: None,
            direction: ImpactQueryDirection::Downstream,
            max_depth: 4,
            layers: vec![],
        },
        summary: ImpactSummary::default(),
        coverage: ImpactCoverage {
            complete: false,
            analyzers: BTreeMap::from([("graph".into(), "ready".into())]),
            truncated_branches: 0,
            limitations: vec!["Static only.".into()],
        },
        nodes: sample_nodes(extra_nodes),
        edges: vec![ImpactEdge {
            from: "file:src/orders.ts".into(),
            to: "table:orders".into(),
            relation: ImpactEdgeRelation::Reads,
            provenance: EdgeProvenance::SqlLiteral,
            evidence: vec![ImpactEvidence {
                file: "src/orders.ts".into(),
                line: Some(10),
                detail: "SELECT * FROM orders".into(),
                project: None,
            }],
            evidence_total: 1,
        }],
        gaps: vec![ImpactGap {
            kind: ImpactGapKind::DynamicSql,
            node_id: Some("file:src/orders.ts".into()),
            layer: Some(ImpactLayer::Data),
            file: Some("src/orders.ts".into()),
            line: Some(42),
            message: huge_msg.unwrap_or("SQL built dynamically").into(),
            project: None,
        }],
    };
    report.canonicalize();
    report
}

fn base_params() -> ImpactAnalysisParams {
    ImpactAnalysisParams {
        targets: Some(vec!["table:orders".into()]),
        ..Default::default()
    }
}

#[test]
fn validates_bounds_selectors_direction_layers_and_revision() {
    assert!(validate(&ImpactAnalysisParams::default()).is_err());
    assert!(validate(&base_params()).is_ok());

    let mut bad = base_params();
    bad.depth = Some(9);
    assert!(validate(&bad).is_err());

    let mut bad_dir = base_params();
    bad_dir.direction = Some("sideways".into());
    assert!(validate(&bad_dir).is_err());

    let mut bad_layer = base_params();
    bad_layer.layers = Some(vec!["invalid".into()]);
    assert!(validate(&bad_layer).is_err());

    let mut bad_budget = base_params();
    bad_budget.max_bytes = Some(512);
    assert!(validate(&bad_budget).is_err());
    bad_budget.max_bytes = Some(20_000);
    assert!(validate(&bad_budget).is_err());

    let mut bad_rev = base_params();
    bad_rev.expected_revision = Some("short".into());
    assert!(validate(&bad_rev).is_err());

    let mut both_paths = base_params();
    both_paths.path = Some("a".into());
    both_paths.paths = Some(vec!["a".into(), "b".into()]);
    assert!(validate(&both_paths).is_err());
}

#[test]
fn enforces_exact_byte_budgets_1024_4096_16384_and_record_ordering() {
    let report = sample_report(40, None);
    let records = build_records(&report);
    assert_eq!(records[0]["kind"], "seed");
    assert_eq!(records[1]["kind"], "gap");
    assert_eq!(records[2]["kind"], "impact_node");
    assert_eq!(records[2]["tier"], "direct");
    assert_eq!(records[2]["node"]["depth"], 1);

    for cap in [1024usize, 4096, 16384] {
        let mut p = base_params();
        p.max_bytes = Some(cap);
        p.limit = Some(100);
        let page = impact_value(&report, &p).unwrap();
        let encoded = serde_json::to_string(&page).unwrap();
        assert!(
            encoded.len() <= cap,
            "cap={cap} exceeded: {} bytes",
            encoded.len()
        );
        assert_eq!(page["complete"], false);
        assert_eq!(page["coverage_status"], "partial");
        assert_eq!(page["budget"]["used_bytes"], encoded.len());
    }
}

#[test]
fn unicode_oversized_record_is_omitted_explicitly_and_stale_revision_fails() {
    let huge_unicode = "ÄÖÜß🚀".repeat(400);
    let report = sample_report(2, Some(&huge_unicode));

    let mut p = base_params();
    p.max_bytes = Some(1024);
    p.offset = Some(1);
    let page = impact_value(&report, &p).unwrap();
    let encoded = serde_json::to_string(&page).unwrap();
    assert!(encoded.len() <= 1024, "len={}", encoded.len());
    assert_eq!(page["omitted_oversized"], 1);
    assert_eq!(page["omissions"][0]["index"], 1);
    assert_eq!(page["omissions"][0]["reason"], "item_exceeds_byte_budget");
    assert_eq!(page["next_offset"], 2);
    assert_eq!(page["coverage_status"], "partial");

    let mut stale = base_params();
    stale.expected_revision = Some("0".repeat(64));
    let err = impact_value(&report, &stale).unwrap_err();
    assert!(err.message.contains("revision changed"), "{}", err.message);
}

#[test]
fn root_and_symlink_escapes_are_rejected_for_path_and_paths() {
    let outer = tempfile::tempdir().unwrap();
    let server_root = outer.path().join("workspace");
    let secret = outer.path().join("outside");
    fs::create_dir_all(server_root.join("repo-a")).unwrap();
    fs::create_dir_all(&secret).unwrap();

    let mut p1 = base_params();
    p1.path = Some("../outside".into());
    assert!(resolve_roots(&server_root, &p1).is_err());

    let mut p2 = base_params();
    p2.paths = Some(vec!["repo-a".into(), "../outside".into()]);
    assert!(resolve_roots(&server_root, &p2).is_err());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, server_root.join("link-out")).unwrap();
        let mut p3 = base_params();
        p3.paths = Some(vec!["repo-a".into(), "link-out".into()]);
        assert!(resolve_roots(&server_root, &p3).is_err());
    }
}

#[test]
fn change_context_include_impact_is_byte_identical_when_false_and_links_when_true() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
    fs::write(
        root.join("src/b.ts"),
        "import { a } from './a';\nexport const b = a + 1;\n",
    )
    .unwrap();

    let opts_off = ChangeContextOptions {
        targets: vec!["src/a.ts".into()],
        include_impact: false,
        ..Default::default()
    };
    let ctx_default = build_change_context_with_impact(root, &opts_off).unwrap();
    let ctx_plain = svelo_engine::build_change_context(root, &opts_off).unwrap();
    let p_none = ChangeContextParams {
        targets: Some(vec!["src/a.ts".into()]),
        include_impact: None,
        ..Default::default()
    };
    let p_false = ChangeContextParams {
        targets: Some(vec!["src/a.ts".into()]),
        include_impact: Some(false),
        ..Default::default()
    };
    let v_plain = context_value(&ctx_plain, &p_none).unwrap();
    let v_false = context_value(&ctx_default, &p_false).unwrap();
    assert_eq!(v_plain.to_string(), v_false.to_string());
    assert!(!v_false.to_string().contains("cross_layer_impact_summary"));

    let opts_on = ChangeContextOptions {
        targets: vec!["src/a.ts".into()],
        include_impact: true,
        ..Default::default()
    };
    let ctx_on = build_change_context_with_impact(root, &opts_on).unwrap();
    assert_ne!(ctx_default.revision, ctx_on.revision);
    let p_true = ChangeContextParams {
        targets: Some(vec!["src/a.ts".into()]),
        include_impact: Some(true),
        ..Default::default()
    };
    let v_true: Value = context_value(&ctx_on, &p_true).unwrap();
    assert!(
        v_true["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["kind"] == "cross_layer_impact_summary"),
        "expected cross_layer_impact_summary in {v_true}"
    );
}
