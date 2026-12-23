//! Fail-first unit & integration tests for ADR Markdown scanner, deterministic
//! TOML/Markdown merge, `architecture_context` integration, and arc42 Chapter 9
//! wiring (F3, Ticket 07).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use svelo_core::{
    AdrDriftStatus, AdrGuardKind, AdrGuardStatus, ArchitectureDecision, Config, CustomRule,
    CypherRule, DependencyRule, DocLang, Finding, FindingKind, FitnessRuleKind, FitnessSeverity,
    Graph, GraphBuilder, LayerConfig, LayerOrigin, Ref, Report, Severity, Status, StringOrList,
    Summary,
};
use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

use crate::adr_drift::analyze_adr_drift;
use crate::arc42::arc42_document;
use crate::architecture::architecture_context;
use crate::config::load_config;

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn base_graph(root: &Path) -> Graph {
    let mut builder = GraphBuilder::new();
    let domain = builder.ensure_path("domain/model.ts", Some("ts"));
    let ui = builder.ensure_path("ui/view.ts", Some("ts"));
    builder
        .edge(
            ui,
            domain,
            Ref {
                file: "src/ui/view.ts".into(),
                line: 1,
                raw: "import { Model } from '../domain/model';".into(),
            },
        )
        .unwrap();
    builder.build(root.to_string_lossy().into_owned())
}

fn base_config(adr_dir: Option<&str>) -> Config {
    let mut config = Config {
        layers: vec![
            LayerConfig {
                name: "domain".into(),
                contains: vec!["domain/**".into()],
                may_depend_on: vec![],
                origin: LayerOrigin::Declared,
            },
            LayerConfig {
                name: "ui".into(),
                contains: vec!["ui/**".into()],
                may_depend_on: vec!["domain".into()],
                origin: LayerOrigin::Declared,
            },
        ],
        dependency_rules: vec![DependencyRule {
            name: "no-ui-to-db".into(),
            from: vec!["ui/**".into()],
            to: vec!["db/**".into()],
            severity: Severity::Error,
            message: "UI must not access DB directly".into(),
        }],
        ..Default::default()
    };
    config.rules.custom.push(CustomRule {
        id: "domain-no-infra".into(),
        kind: Some(FitnessRuleKind::ForbidDependency),
        severity: FitnessSeverity::Error,
        from: Some(StringOrList::from("domain/**")),
        to: Some(StringOrList::from("infra/**")),
        ..Default::default()
    });
    config.rules.cypher.push(CypherRule {
        id: "no-god-module".into(),
        query: "MATCH (m:module) RETURN m.name".into(),
        severity: FitnessSeverity::Warn,
        ..Default::default()
    });
    config.architecture.adr_dir = adr_dir.map(str::to_owned);
    config
}

fn empty_report(findings: Vec<Finding>) -> Report {
    Report {
        schema_version: 1,
        semantic: None,
        review_kpis: None,
        summary: Summary {
            nodes: 2,
            edges: 1,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        },
        config: Default::default(),
        findings,
        metrics: Default::default(),
    }
}

fn make_finding(kind: FindingKind, id: &str) -> Finding {
    Finding {
        kind,
        id: id.into(),
        severity: Severity::Error,
        nodes: vec!["ui/view.ts".into(), "db/repo.ts".into()],
        edge_count: 1,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: vec![],
        message: Some(id.into()),
        evidence: vec![],
    }
}

fn write_scan_fixtures(root: &Path) {
    write_file(
        root,
        "svelo.toml",
        "[architecture]\nadr_dir = \"docs/adr\"\n",
    );
    write_file(
        root,
        "docs/adr/0001-domain-isolation.md",
        "# ADR 0001: Domain isolation\n\n- **Status:** accepted\n- **Guards:** `layer:domain`, `dep:no-ui-to-db`\n",
    );
    write_file(
        root,
        "docs/adr/0002-yaml-guards.md",
        "---\r\nguards:\r\n  - rule:domain-no-infra\r\n  - layer:ui\r\n---\r\n# ADR-0002: Frontmatter guards\r\n\r\n- **Status**: accepted\r\n",
    );
    write_file(
        root,
        "docs/adr/0003-svelo-rules.md",
        "---\nsvelo_rules:\n  - cypher:no-god-module\n---\n# ADR 0003: Cypher constraint\n\n- **Status:** accepted\n",
    );
    write_file(
        root,
        "docs/adr/0004-superseded.md",
        "# ADR 0004: Legacy store\n\n- **Status:** superseded by ADR 0001\n",
    );
    write_file(
        root,
        "docs/adr/0005-paper-only.md",
        "# ADR 0005: Manual convention\n\n- **Status:** accepted\n",
    );
}

#[test]
fn scans_markdown_heading_status_and_inline_guards() {
    let dir = tempfile::tempdir().unwrap();
    write_scan_fixtures(dir.path());
    let loaded = load_config(None, dir.path()).expect("adr_dir config must parse cleanly");
    assert_eq!(
        loaded.config.architecture.adr_dir.as_deref(),
        Some("docs/adr")
    );

    let findings = vec![make_finding(
        FindingKind::DependencyRule,
        "dependency-rule:no-ui-to-db:abc123",
    )];
    let cfg = base_config(Some("docs/adr"));
    let report = analyze_adr_drift(dir.path(), &cfg, &base_graph(dir.path()), &findings);
    let s = &report.summary;
    assert_eq!(s.total, 5);
    assert_eq!(s.drifted, 1);
    assert_eq!(s.superseded, 1);
    assert_eq!(s.paper_adr, 1);

    let d1 = &report.decisions[0];
    assert_eq!(d1.id, "ADR-0001");
    assert_eq!(d1.title, "Domain isolation");
    assert_eq!(d1.decision_status, "accepted");
    assert_eq!(d1.status, AdrDriftStatus::Drifted);
    let g1: Vec<_> = d1
        .guards
        .iter()
        .map(|g| (g.guard.as_str(), g.status))
        .collect();
    assert_eq!(
        g1,
        vec![
            ("layer:domain", AdrGuardStatus::Enforced),
            ("dep:no-ui-to-db", AdrGuardStatus::Violated),
        ]
    );
    assert_eq!(report.decisions[3].status, AdrDriftStatus::Superseded);
    assert_eq!(report.decisions[4].status, AdrDriftStatus::PaperAdr);
}

#[test]
fn scans_yaml_frontmatter_guards_and_svelo_rules() {
    let dir = tempfile::tempdir().unwrap();
    write_scan_fixtures(dir.path());
    let findings = vec![make_finding(
        FindingKind::FitnessRule,
        "fitness-unmeasured:no-god-module",
    )];
    let cfg = base_config(Some("docs/adr"));
    let report = analyze_adr_drift(dir.path(), &cfg, &base_graph(dir.path()), &findings);

    let d2 = &report.decisions[1];
    assert_eq!(d2.id, "ADR-0002");
    assert_eq!(d2.title, "Frontmatter guards");
    assert_eq!(d2.decision_status, "accepted");
    assert_eq!(d2.status, AdrDriftStatus::Enforced);
    let g2: Vec<&str> = d2.guards.iter().map(|g| g.guard.as_str()).collect();
    assert_eq!(g2, vec!["rule:domain-no-infra", "layer:ui"]);

    let d3 = &report.decisions[2];
    assert_eq!(d3.id, "ADR-0003");
    assert_eq!(d3.status, AdrDriftStatus::Unmeasured);
    assert_eq!(d3.guards.len(), 1);
    assert_eq!(d3.guards[0].guard, "cypher:no-god-module");
}

#[test]
fn ignores_lookalike_headings_bullets_code_fences_and_non_adr_files() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "docs/adr/0010-real.md",
        concat!(
            "# ADR 0010: Real boundary\n\n",
            "- **Status:** accepted\n",
            "- **Guards:** `layer:domain`\n\n",
            "## ADR 0099: Subheading lookalike\n",
            "- **Related Guards:** dep:lookalike\n",
            "- **Decision Status:** deprecated\n",
            "- **Guardrails:** rule:lookalike\n\n",
            "```markdown\n",
            "# ADR 9999: Fenced example\n",
            "- **Status:** superseded\n",
            "- **Guards:** dep:in-code-fence\n",
            "```\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/README.md",
        "# Architecture Decision Records\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );
    write_file(
        dir.path(),
        "docs/adr/0011-notes.txt",
        "# ADR 0011: Non-markdown file\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );

    let config = base_config(Some("docs/adr"));
    let graph = base_graph(dir.path());
    let report = analyze_adr_drift(dir.path(), &config, &graph, &[]);

    assert_eq!(report.decisions.len(), 1, "{:?}", report.decisions);
    let item = &report.decisions[0];
    assert_eq!(item.id, "ADR-0010");
    assert_eq!(item.title, "Real boundary");
    assert_eq!(item.decision_status, "accepted");
    assert_eq!(item.status, AdrDriftStatus::Enforced);
    let guards: Vec<&str> = item.guards.iter().map(|g| g.guard.as_str()).collect();
    assert_eq!(guards, vec!["layer:domain"]);
}

fn decision(id: &str, title: &str, status: &str, guards: &[&str]) -> ArchitectureDecision {
    ArchitectureDecision {
        id: id.into(),
        title: title.into(),
        status: status.into(),
        guards: guards.iter().map(|s| (*s).into()).collect(),
        ..Default::default()
    }
}

#[test]
fn merges_toml_and_markdown_by_id_deduplicates_guards_and_sorts_stably() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "docs/adr/0035-deep.md",
        "---\nguards:\n  - layer:domain\n  - rule:domain-no-infra\n---\n# ADR 0035: Markdown title\n\n- **Status:** proposed\n- **Guards:** `layer:domain`, `layer:domain`, dep:no-ui-to-db\n",
    );
    write_file(
        dir.path(),
        "docs/adr/0020-mid.md",
        "# ADR 0020: Middle markdown\n\n- **Status:** accepted\n",
    );
    write_file(
        dir.path(),
        "docs/adr/0002-early.md",
        "# ADR 0002: Early markdown\n\n- **Status:** accepted\n- **Guards:** layer:ui\n",
    );

    let mut config = base_config(Some("docs/adr"));
    config.architecture.decisions = vec![
        decision(
            "0035",
            "TOML Override Title",
            "accepted",
            &["dep:no-ui-to-db", "cypher:no-god-module", "dep:no-ui-to-db"],
        ),
        decision("ADR-0010", "TOML Only", "accepted", &["layer:domain"]),
    ];
    let graph = base_graph(dir.path());
    let report = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    assert_eq!(report, analyze_adr_drift(dir.path(), &config, &graph, &[]));
    assert_eq!(report.decisions.len(), 4, "{:?}", report.decisions);

    let ids: Vec<&str> = report.decisions.iter().map(|d| d.id.as_str()).collect();
    let mut sorted_ids = ids.clone();
    sorted_ids.sort();
    assert_eq!(ids, sorted_ids, "decisions must be stably sorted by id");

    let merged = report
        .decisions
        .iter()
        .find(|d| d.id == "ADR-0035" || d.id == "0035")
        .expect("0035 and ADR-0035 must merge into a single entry");
    assert_eq!(merged.title, "TOML Override Title");
    assert_eq!(merged.decision_status, "accepted");
    assert_eq!(
        merged.guards.len(),
        4,
        "duplicate guards must be deduplicated"
    );
    let guard_set: BTreeSet<&str> = merged.guards.iter().map(|g| g.guard.as_str()).collect();
    assert_eq!(
        guard_set,
        BTreeSet::from([
            "layer:domain",
            "dep:no-ui-to-db",
            "rule:domain-no-infra",
            "cypher:no-god-module",
        ])
    );
}

#[test]
fn rejects_traversal_absolute_and_symlinked_adr_dir_without_reading_outside() {
    let parent = tempfile::tempdir().unwrap();
    let outside = parent.path().join("outside");
    let repo = parent.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    write_file(
        &outside,
        "0001-secret.md",
        "# ADR 0001: Secret outside\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );
    write_file(
        &repo,
        "svelo.toml",
        "[architecture]\nadr_dir = \"../outside\"\n",
    );
    let loaded = load_config(None, &repo).expect("traversal TOML fixture must parse cleanly");
    assert_eq!(
        loaded.config.architecture.adr_dir.as_deref(),
        Some("../outside")
    );

    let graph = base_graph(&repo);
    let traversal = analyze_adr_drift(&repo, &base_config(Some("../outside")), &graph, &[]);
    assert!(
        traversal.decisions.is_empty(),
        "traversal adr_dir must not read outside root: {:?}",
        traversal.decisions
    );

    let abs_path = outside.to_string_lossy().into_owned();
    let absolute = analyze_adr_drift(&repo, &base_config(Some(&abs_path)), &graph, &[]);
    assert!(
        absolute.decisions.is_empty(),
        "absolute adr_dir must not read outside root: {:?}",
        absolute.decisions
    );

    #[cfg(unix)]
    {
        fs::create_dir_all(repo.join("docs")).unwrap();
        std::os::unix::fs::symlink(&outside, repo.join("docs/adr")).unwrap();
        let symlinked = analyze_adr_drift(&repo, &base_config(Some("docs/adr")), &graph, &[]);
        assert!(
            symlinked.decisions.is_empty(),
            "symlinked adr_dir must not be followed: {:?}",
            symlinked.decisions
        );
    }
}

#[test]
fn skips_symlink_and_dangling_symlink_adr_files_while_keeping_valid_siblings() {
    let parent = tempfile::tempdir().unwrap();
    let outside = parent.path().join("outside");
    let repo = parent.path().join("repo");
    write_file(
        &outside,
        "secret.md",
        "# ADR 0002: Escaped secret\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );
    write_file(
        &repo,
        "docs/adr/0001-valid.md",
        "# ADR 0001: Valid sibling\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );

    #[cfg(unix)]
    {
        let adr_dir = repo.join("docs/adr");
        std::os::unix::fs::symlink(outside.join("secret.md"), adr_dir.join("0002-escape.md"))
            .unwrap();
        std::os::unix::fs::symlink(
            adr_dir.join("0001-valid.md"),
            adr_dir.join("0003-internal-link.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            adr_dir.join("does-not-exist.md"),
            adr_dir.join("0004-dangling.md"),
        )
        .unwrap();
    }

    let config = base_config(Some("docs/adr"));
    let graph = base_graph(&repo);
    let report = analyze_adr_drift(&repo, &config, &graph, &[]);
    assert_eq!(report.decisions.len(), 1, "{:?}", report.decisions);
    assert_eq!(report.decisions[0].id, "ADR-0001");
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
}

#[test]
fn skips_oversized_500kib_and_malformed_adr_files_safely() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "docs/adr/0001-valid.md",
        "# ADR 0001: Valid ADR\n\n- **Status:** accepted\n- **Guards:** layer:domain\n",
    );
    let oversized = format!(
        "# ADR 0002: Oversized ADR\n\n- **Status:** accepted\n- **Guards:** layer:domain\n\n{}\n",
        "x".repeat(500 * 1024)
    );
    write_file(dir.path(), "docs/adr/0002-oversized.md", &oversized);
    fs::write(
        dir.path().join("docs/adr/0003-binary.md"),
        [0xFF, 0xFE, 0x00, b'#', b' ', 0x80],
    )
    .unwrap();
    write_file(
        dir.path(),
        "docs/adr/0004-unclosed-frontmatter.md",
        "---\nguards:\n  - layer:domain\n# ADR 0004: Unclosed frontmatter\n- **Status:** accepted\n",
    );

    let config = base_config(Some("docs/adr"));
    let graph = base_graph(dir.path());
    let report = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    assert_eq!(report.decisions.len(), 1, "{:?}", report.decisions);
    assert_eq!(report.decisions[0].id, "ADR-0001");
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
}

#[test]
fn caps_scanned_adr_files_at_500_deterministically() {
    let dir = tempfile::tempdir().unwrap();
    for i in 1..=515 {
        write_file(
            dir.path(),
            &format!("docs/adr/{i:04}-decision.md"),
            &format!(
                "# ADR {i:04}: Decision {i}\n\n- **Status:** accepted\n- **Guards:** layer:domain\n"
            ),
        );
    }

    let config = base_config(Some("docs/adr"));
    let graph = base_graph(dir.path());
    let first = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    let second = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    assert_eq!(first.summary.total, 500);
    assert_eq!(first.decisions.len(), 500);
    assert_eq!(
        first, second,
        "500-file cap must select files deterministically"
    );
}

#[test]
fn handles_adversarial_nested_markdown_markers_in_linear_single_pass() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = String::with_capacity(210 * 1024);
    body.push_str(
        "# ADR 0042: Bounded parse\n\n- **Status:** accepted\n- **Guards:** `layer:domain`\n\n",
    );
    for _ in 0..2000 {
        body.push_str("> - **Guards:** ````****dep:fake, ````****rule:fake, # ADR ");
        body.push_str(&"*".repeat(32));
        body.push('\n');
    }
    assert!(
        body.len() < 256 * 1024,
        "fixture must stay below 256 KiB cap"
    );
    write_file(dir.path(), "docs/adr/0042-adversarial.md", &body);

    let config = base_config(Some("docs/adr"));
    let graph = base_graph(dir.path());
    let report = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    assert_eq!(report.decisions.len(), 1);
    assert_eq!(report.decisions[0].id, "ADR-0042");
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);
    assert_eq!(report.decisions[0].guards.len(), 1);
    assert_eq!(report.decisions[0].guards[0].guard, "layer:domain");
}

#[test]
fn architecture_context_omits_adr_drift_when_empty_and_embeds_it_when_adrs_exist() {
    let dir = tempfile::tempdir().unwrap();
    let graph = base_graph(dir.path());
    let report = empty_report(vec![]);

    let empty_ctx = architecture_context(dir.path(), &Config::default(), &graph, &report);
    assert_eq!(empty_ctx.adr_drift, None);
    let empty_json = serde_json::to_string(&empty_ctx).unwrap();
    assert!(
        !empty_json.contains("\"adr_drift\""),
        "empty adr_drift must be omitted from JSON: {empty_json}"
    );
    let legacy_back: svelo_core::ArchitectureContext = serde_json::from_str(&empty_json).unwrap();
    assert_eq!(legacy_back.adr_drift, None);

    write_file(
        dir.path(),
        "docs/adr/0001-domain.md",
        "# ADR 0001: Domain isolation\n\n- **Status:** accepted\n- **Guards:** `layer:domain`\n",
    );
    let mut config = base_config(Some("docs/adr"));
    config.architecture.decisions.push(ArchitectureDecision {
        id: "ADR-0002".into(),
        title: "No UI to DB".into(),
        status: "accepted".into(),
        guards: vec!["dep:no-ui-to-db".into()],
        ..Default::default()
    });
    let ctx = architecture_context(dir.path(), &config, &graph, &report);
    let drift = ctx
        .adr_drift
        .as_ref()
        .expect("adr_drift must be populated when ADRs exist");
    assert_eq!(drift.summary.total, 2);
    assert_eq!(drift.summary.enforced, 2);
    let json = serde_json::to_value(&ctx).unwrap();
    assert_eq!(json["adr_drift"]["summary"]["total"], 2);
    assert_eq!(json["adr_drift"]["decisions"][0]["id"], "ADR-0001");
    assert_eq!(json["adr_drift"]["decisions"][1]["id"], "ADR-0002");
}

#[test]
fn arc42_document_renders_chapter_9_adr_drift_table_and_leaves_no_adr_doc_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let graph = base_graph(dir.path());
    let empty_cfg = Config::default();
    let no_adr_doc = arc42_document(dir.path(), &empty_cfg, &graph, &empty_report(vec![])).unwrap();
    let ch9_empty = no_adr_doc.chapters.iter().find(|c| c.number == 9).unwrap();
    assert!(
        !ch9_empty.markdown.contains("| ---"),
        "chapter 9 without ADRs must not render a drift table: {}",
        ch9_empty.markdown
    );

    write_file(
        dir.path(),
        "docs/adr/0001-domain.md",
        "# ADR 0001: Domain isolation\n\n- **Status:** accepted\n- **Guards:** `layer:domain`\n",
    );
    let mut config = base_config(Some("docs/adr"));
    config.architecture.decisions.push(ArchitectureDecision {
        id: "ADR-0002".into(),
        title: "No UI to DB".into(),
        status: "accepted".into(),
        guards: vec!["dep:no-ui-to-db".into()],
        ..Default::default()
    });
    let rep = empty_report(vec![make_finding(
        FindingKind::DependencyRule,
        "dependency-rule:no-ui-to-db:def456",
    )]);

    for lang in [DocLang::En, DocLang::De] {
        config.arc42.lang = lang;
        let doc = arc42_document(dir.path(), &config, &graph, &rep).unwrap();
        let ch9 = doc.chapters.iter().find(|c| c.number == 9).unwrap();
        assert!(
            ch9.markdown.contains("| ---"),
            "chapter 9 ({lang:?}) must include ADR drift table: {}",
            ch9.markdown
        );
        assert!(ch9.markdown.contains("ADR-0001"), "{}", ch9.markdown);
        assert!(ch9.markdown.contains("ADR-0002"), "{}", ch9.markdown);
        assert!(ch9.markdown.contains("layer:domain"), "{}", ch9.markdown);
        assert!(ch9.markdown.contains("dep:no-ui-to-db"), "{}", ch9.markdown);
    }
}

#[test]
fn caps_guards_per_adr_and_deduplicates_500_colliding_files_in_linear_time() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        let content = format!(
            "# ADR 0001: Colliding ADR\n\n- **Status:** accepted\n- **Guards:** `layer:domain`, `rule:dup-{:03}`, `rule:shared`\n",
            i % 120
        );
        write_file(
            dir.path(),
            &format!("docs/adr/0001-part-{i:03}.md"),
            &content,
        );
    }

    let mut fm_guards = String::from("---\nguards:\n");
    for i in 0..100 {
        fm_guards.push_str(&format!("  - rule:fm-{i:03}\n"));
    }
    fm_guards.push_str("---\n# ADR 0002: Many guards\n\n- **Status:** accepted\n- **Guards:** ");
    let inline: Vec<String> = (0..100).map(|i| format!("`rule:in-{i:03}`")).collect();
    fm_guards.push_str(&inline.join(", "));
    fm_guards.push('\n');
    write_file(dir.path(), "docs/adr/0000-many-guards.md", &fm_guards);

    let mut config = base_config(Some("docs/adr"));
    config.architecture.decisions.push(ArchitectureDecision {
        id: "ADR-0003".into(),
        title: "TOML guard cap".into(),
        status: "accepted".into(),
        guards: (0..120).map(|i| format!("rule:toml-{i:03}")).collect(),
        ..Default::default()
    });
    let graph = base_graph(dir.path());
    let first = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    let second = analyze_adr_drift(dir.path(), &config, &graph, &[]);
    assert_eq!(first, second, "capped merge must be deterministic");

    let by_id = |id: &str| {
        first
            .decisions
            .iter()
            .find(|d| d.id == id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };
    assert_eq!(by_id("ADR-0001").guards.len(), 64);
    assert_eq!(by_id("ADR-0002").guards.len(), 64);
    assert_eq!(by_id("ADR-0003").guards.len(), 64);
}

#[test]
fn parses_frontmatter_column_zero_lists_and_ignores_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "docs/adr/0001-col0.md",
        concat!(
            "---\n",
            "guards:\n",
            "- layer:domain\n",
            "- dep:no-ui-to-db\n",
            "tags:\n",
            "- layer:ui\n",
            "---\n",
            "# ADR 0001: Column zero list\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0002-svelo-rules-col0.md",
        concat!(
            "---\n",
            "other:\n",
            "- layer:ui\n",
            "svelo_rules:\n",
            "- rule:domain-no-infra\n",
            "- cypher:no-god-module\n",
            "---\n",
            "# ADR 0002: Column zero svelo_rules\n\n",
            "- **Status:** accepted\n",
        ),
    );

    let cfg = base_config(Some("docs/adr"));
    let report = analyze_adr_drift(dir.path(), &cfg, &base_graph(dir.path()), &[]);
    assert_eq!(report.decisions.len(), 2);

    let g1: Vec<&str> = report.decisions[0]
        .guards
        .iter()
        .map(|g| g.guard.as_str())
        .collect();
    assert_eq!(g1, vec!["layer:domain", "dep:no-ui-to-db"]);
    assert_eq!(report.decisions[0].status, AdrDriftStatus::Enforced);

    let g2: Vec<&str> = report.decisions[1]
        .guards
        .iter()
        .map(|g| g.guard.as_str())
        .collect();
    assert_eq!(g2, vec!["rule:domain-no-infra", "cypher:no-god-module"]);
    assert_eq!(report.decisions[1].status, AdrDriftStatus::Enforced);
}

#[test]
fn parses_frontmatter_trailing_comments_single_scalars_and_quoted_hashes() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "docs/adr/0001-block-comments.md",
        concat!(
            "---\n",
            "guards:\n",
            "  - layer:domain # main domain guard\n",
            "- dep:no-ui-to-db # column-0 trailing comment\n",
            "  - \"rule:rule#1\" # double quoted hash stays intact\n",
            "  - 'rule:rule#2' # single quoted hash stays intact\n",
            "---\n",
            "# ADR 0001: Block comments and quoted hashes\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0002-flow-comments.md",
        concat!(
            "---\n",
            "guards: [layer:domain, dep:no-ui-to-db] # inline flow comment\n",
            "---\n",
            "# ADR 0002: Flow list with trailing comment\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0003-flow-quoted-hashes.md",
        concat!(
            "---\n",
            "guards: [\"rule:rule#1\", 'rule:rule#2'] # trailing comment after quoted flow\n",
            "---\n",
            "# ADR 0003: Flow list with quoted hashes\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0004-single-scalar.md",
        concat!(
            "---\n",
            "guards: layer:domain # single scalar comment\n",
            "---\n",
            "# ADR 0004: Single unquoted scalar\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0005-single-quoted-scalar.md",
        concat!(
            "---\n",
            "guards: \"rule:rule#1\" # quoted scalar with hash\n",
            "---\n",
            "# ADR 0005: Single quoted scalar with hash\n\n",
            "- **Status:** accepted\n",
        ),
    );
    write_file(
        dir.path(),
        "docs/adr/0006-single-uncommented-scalar.md",
        concat!(
            "---\n",
            "svelo_rules: cypher:no-god-module\n",
            "---\n",
            "# ADR 0006: Single scalar svelo_rules\n\n",
            "- **Status:** accepted\n",
        ),
    );

    let mut cfg = base_config(Some("docs/adr"));
    for id in ["rule#1", "rule#2"] {
        cfg.rules.custom.push(CustomRule {
            id: id.into(),
            kind: Some(FitnessRuleKind::ForbidDependency),
            severity: FitnessSeverity::Error,
            from: Some(StringOrList::from("domain/**")),
            to: Some(StringOrList::from("infra/**")),
            ..Default::default()
        });
    }
    let report = analyze_adr_drift(dir.path(), &cfg, &base_graph(dir.path()), &[]);
    assert_eq!(report.decisions.len(), 6);

    let expected: [(&str, &[&str]); 6] = [
        (
            "ADR-0001",
            &[
                "layer:domain",
                "dep:no-ui-to-db",
                "rule:rule#1",
                "rule:rule#2",
            ],
        ),
        ("ADR-0002", &["layer:domain", "dep:no-ui-to-db"]),
        ("ADR-0003", &["rule:rule#1", "rule:rule#2"]),
        ("ADR-0004", &["layer:domain"]),
        ("ADR-0005", &["rule:rule#1"]),
        ("ADR-0006", &["cypher:no-god-module"]),
    ];
    for (decision, (id, want_guards)) in report.decisions.iter().zip(expected) {
        assert_eq!(decision.id, id);
        let got: Vec<&str> = decision.guards.iter().map(|g| g.guard.as_str()).collect();
        assert_eq!(got, want_guards, "{id}");
        assert_eq!(decision.status, AdrDriftStatus::Enforced, "{id}");
    }
}

#[test]
fn surfaces_invalid_frontmatter_guard_values_instead_of_silently_dropping() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            "docs/adr/0001-flow-map.md",
            "---\nguards: { bad: value }\n---\n# ADR 0001: Flow map\n\n- **Status:** accepted\n",
        ),
        (
            "docs/adr/0002-unclosed-flow.md",
            "---\nguards: [layer:domain\n---\n# ADR 0002: Unclosed flow\n\n- **Status:** accepted\n",
        ),
        (
            "docs/adr/0003-block-map.md",
            "---\nguards:\n  nested: value\n---\n# ADR 0003: Block map\n\n- **Status:** accepted\n",
        ),
        (
            "docs/adr/0004-bool-scalar.md",
            "---\nguards: true\n---\n# ADR 0004: Bool scalar\n\n- **Status:** accepted\n",
        ),
        (
            "docs/adr/0005-number-scalar.md",
            "---\nguards: 42\n---\n# ADR 0005: Number scalar\n\n- **Status:** accepted\n",
        ),
        (
            "docs/adr/0006-non-string-items.md",
            "---\nguards:\n  - key: val\n  - 42\n  - true\n---\n# ADR 0006: Non-string list items\n\n- **Status:** accepted\n",
        ),
    ];
    for (rel, contents) in cases {
        write_file(dir.path(), rel, contents);
    }

    let cfg = base_config(Some("docs/adr"));
    let report = analyze_adr_drift(dir.path(), &cfg, &base_graph(dir.path()), &[]);
    assert_eq!(report.decisions.len(), 6);

    for item in &report.decisions {
        assert_eq!(
            item.status,
            AdrDriftStatus::Drifted,
            "{} must surface invalid frontmatter guard instead of silently dropping it: {:?}",
            item.id,
            item.guards
        );
        assert!(
            !item.guards.is_empty(),
            "{} must have at least one visible invalid guard",
            item.id
        );
        assert!(
            item.guards.iter().any(|g| g.kind == AdrGuardKind::Invalid
                && g.status == AdrGuardStatus::MissingRule
                && g.reason.as_deref().is_some_and(|r| !r.trim().is_empty())),
            "{} must contain an Invalid/MissingRule guard with reason: {:?}",
            item.id,
            item.guards
        );
    }
    assert_eq!(
        report.decisions[5].guards.len(),
        3,
        "all three non-string list items must remain visible: {:?}",
        report.decisions[5].guards
    );
}

#[test]
fn parses_large_frontmatter_guard_lists_in_linear_cpu_time() {
    let build = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut block = String::from("---\nguards:\n");
        for i in 0..n {
            block.push_str(&format!("- \"rule:r#{i:04}\" # comment # {i:04}\n"));
        }
        block.push_str("---\n# ADR 0001: Large block\n\n- **Status:** accepted\n");
        assert!(block.len() < 256 * 1024, "block fixture must fit 256 KiB");
        write_file(dir.path(), "docs/adr/0001-large-block.md", &block);

        let items: Vec<String> = (0..n).map(|i| format!("\"rule:f#{i:04}\"")).collect();
        let flow = format!(
            "---\nguards: [{}] # trailing flow comment\n---\n# ADR 0002: Large flow\n\n- **Status:** accepted\n",
            items.join(", ")
        );
        assert!(flow.len() < 256 * 1024, "flow fixture must fit 256 KiB");
        write_file(dir.path(), "docs/adr/0002-large-flow.md", &flow);
        dir
    };

    let (small_dir, large_dir) = (build(500), build(2_000));
    let cfg = base_config(Some("docs/adr"));
    let (small_graph, large_graph) = (base_graph(small_dir.path()), base_graph(large_dir.path()));

    let run = |root: &Path, graph: &Graph| {
        let report = analyze_adr_drift(root, &cfg, graph, &[]);
        assert_eq!(report.decisions.len(), 2);
        assert_eq!(
            report.decisions[0].guards.len(),
            64,
            "large column-0 frontmatter must retain 64 capped guards"
        );
        assert_eq!(report.decisions[0].guards[0].guard, "rule:r#0000");
        assert_eq!(report.decisions[0].guards[63].guard, "rule:r#0063");
        assert_eq!(
            report.decisions[1].guards.len(),
            64,
            "large flow-list frontmatter with comments must retain 64 capped guards"
        );
        assert_eq!(report.decisions[1].guards[0].guard, "rule:f#0000");
        assert_eq!(report.decisions[1].guards[63].guard, "rule:f#0063");
    };

    run(small_dir.path(), &small_graph);
    let (small_cpu, large_cpu) = fastest_pair(
        3,
        || run(small_dir.path(), &small_graph),
        || run(large_dir.path(), &large_graph),
    );
    assert!(small_cpu >= MIN_SMALL_SECS, "small_cpu={small_cpu:.4}s");
    let ratio = large_cpu / small_cpu;
    assert!(
        ratio < 8.0,
        "4x frontmatter guard list took {ratio:.2}x CPU ({small_cpu:.4}s vs {large_cpu:.4}s)"
    );
}
