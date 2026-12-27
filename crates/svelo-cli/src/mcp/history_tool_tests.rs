use std::fs;
use std::path::Path;
use std::process::Command;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::ErrorCode;
use serde_json::Value;

use crate::mcp::history_tools::{
    ArchitectureHistoryParams, BlameFindingParams, blame_value, history_value,
};
use crate::mcp::server::SveloTools;
use crate::mcp::tools::MAX_RESPONSE_BYTES;

fn run_git(root: &Path, args: &[&str], date: Option<&str>) {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args);
    if let Some(ts) = date {
        cmd.env("GIT_AUTHOR_DATE", ts).env("GIT_COMMITTER_DATE", ts);
    }
    let out = cmd.output().expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn fixture_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q", "-b", "main"], None);
    run_git(
        dir.path(),
        &["config", "user.email", "dev@example.invalid"],
        None,
    );
    run_git(dir.path(), &["config", "user.name", "Dev"], None);
    run_git(dir.path(), &["config", "commit.gpgsign", "false"], None);
    fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n",
    )
    .expect("toml");
    for (files, msg, date) in [
        (
            vec![
                (
                    "src/a/index.ts",
                    "import '../b/index';\nexport const a = 1;\n",
                ),
                ("src/b/index.ts", "export const b = 1;\n"),
            ],
            "c1 clean",
            "2026-01-10T10:00:00Z",
        ),
        (
            vec![(
                "src/b/index.ts",
                "import '../a/index';\nexport const b = 2;\n",
            )],
            "c2 cycle",
            "2026-02-10T10:00:00Z",
        ),
    ] {
        for (rel, content) in files {
            let p = dir.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
        run_git(dir.path(), &["add", "-A"], None);
        run_git(dir.path(), &["commit", "-qm", msg], Some(date));
    }
    dir
}

#[tokio::test]
async fn rejects_path_escape_and_enforces_hard_caps_before_git_access() {
    let dir = fixture_repo();
    let tools = SveloTools::new(dir.path().to_path_buf());

    for bad_path in ["../outside", "/tmp"] {
        let err = tools
            .architecture_history(Parameters(ArchitectureHistoryParams {
                path: Some(bad_path.into()),
                ..Default::default()
            }))
            .await
            .expect_err("escape rejected");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

        let err2 = tools
            .blame_finding(Parameters(BlameFindingParams {
                path: Some(bad_path.into()),
                finding_kind: "cycle".into(),
                cycle_id: Some("scc-1".into()),
                ..Default::default()
            }))
            .await
            .expect_err("blame escape rejected");
        assert_eq!(err2.code, ErrorCode::INVALID_PARAMS);
    }

    // Hard cap on max_points (1..=24)
    for bad in [0, 25] {
        let err = tools
            .architecture_history(Parameters(ArchitectureHistoryParams {
                max_points: Some(bad),
                ..Default::default()
            }))
            .await
            .expect_err("cap enforced");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    // Hard cap on max_probes (1..=25) & ambiguous target
    for bad in [0, 26] {
        let err = tools
            .blame_finding(Parameters(BlameFindingParams {
                finding_kind: "cycle".into(),
                cycle_id: Some("scc-1".into()),
                max_probes: Some(bad),
                ..Default::default()
            }))
            .await
            .expect_err("probe cap enforced");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }
    let ambiguous = tools
        .blame_finding(Parameters(BlameFindingParams {
            finding_kind: "cycle".into(),
            cycle_id: Some("scc-1".into()),
            shared_table: Some("orders".into()),
            ..Default::default()
        }))
        .await
        .expect_err("ambiguous target rejected");
    assert_eq!(ambiguous.code, ErrorCode::INVALID_PARAMS);
}

#[tokio::test]
async fn history_and_blame_tools_are_strictly_read_only_and_within_4kib() {
    let dir = fixture_repo();
    let tools = SveloTools::new(dir.path().to_path_buf());

    let hist_raw = tools
        .architecture_history(Parameters(ArchitectureHistoryParams {
            since: Some("2026-01-01".into()),
            step: Some("month".into()),
            ..Default::default()
        }))
        .await
        .expect("history");
    assert!(
        hist_raw.len() <= MAX_RESPONSE_BYTES,
        "history response exceeded 4 KiB: {}",
        hist_raw.len()
    );
    let hist: Value = serde_json::from_str(&hist_raw).expect("json");
    assert_eq!(hist["semantic_status"], "unmeasured");
    assert_eq!(hist["git"]["shallow"], false);
    assert_eq!(hist["points"].as_array().unwrap().len(), 2);
    assert!(!hist["limitations"].as_array().unwrap().is_empty());

    let blame_raw = tools
        .blame_finding(Parameters(BlameFindingParams {
            finding_kind: "cycle".into(),
            cycle_id: Some("scc-1".into()),
            since: Some("2026-01-01".into()),
            ..Default::default()
        }))
        .await
        .expect("blame");
    assert!(
        blame_raw.len() <= MAX_RESPONSE_BYTES,
        "blame response exceeded 4 KiB: {}",
        blame_raw.len()
    );
    let blame: Value = serde_json::from_str(&blame_raw).expect("json");
    assert_eq!(blame["status"], "found");
    assert_eq!(blame["confidence"], "exact_transition");
    assert_eq!(blame["culprit"]["subject"], "c2 cycle");
    assert!(!blame["introducing_edges"].as_array().unwrap().is_empty());

    // Strictly read-only: no files created under .svelo/history/
    assert!(
        !dir.path().join(".svelo/history").exists(),
        "MCP history/blame tools must never write to .svelo/history/"
    );
}

#[test]
fn large_history_and_blame_responses_are_truncated_to_4kib() {
    use svelo_engine::{
        ArchitectureHistoryReport, BlameConfidence, BlameEdgeEvidence, BlameMode,
        BlameMonotonicity, BlameReport, BlameStatus, BlameTarget, CycleMatchMode,
        GitHistoryEvidence, HistoryPoint, HistoryPointStatus, HistoryStep,
    };

    let points: Vec<HistoryPoint> = (0..60)
        .map(|i| HistoryPoint {
            commit_sha: format!("{i:040x}"),
            short_sha: format!("{i:07x}"),
            timestamp: 1_700_000_000 + i,
            date: "2026-01-01".into(),
            commit_subject: format!("commit {i}"),
            tag: None,
            status: HistoryPointStatus::Ok,
            cache_hit: false,
            diagnostic: None,
            semantic_status: "unmeasured".into(),
            nodes: 10,
            edges: 20,
            sccs: 1,
            largest_scc: 3,
            cyclic_nodes: 3,
            acd: 1.5,
            nccd: 0.75,
            layer_violations: 0,
            cycle_hashes: vec![],
            health: None,
            services_summary: None,
        })
        .collect();
    let report = ArchitectureHistoryReport {
        schema_version: 1,
        definition: "architecture-history/v1".into(),
        tip_ref: "HEAD".into(),
        tip_commit: "a".repeat(40),
        since: "12.months".into(),
        step: HistoryStep::Commit,
        config_hash: "b".repeat(64),
        module_depth: 1,
        include_services: false,
        semantic_status: "unmeasured".into(),
        cancelled: false,
        cached_points: 0,
        computed_points: 60,
        skipped_points: 0,
        points,
        evidence: GitHistoryEvidence::default(),
        limitations: vec!["static only".into()],
    };
    let val = history_value(&report, 0, 60);
    let encoded = val.to_string();
    assert!(encoded.len() <= MAX_RESPONSE_BYTES, "len={}", encoded.len());
    assert_eq!(val["truncated"], true);

    let big_blame = BlameReport {
        schema_version: 1,
        definition: "architecture-blame/v1".into(),
        status: BlameStatus::Found,
        confidence: BlameConfidence::ExactTransition,
        monotonicity: BlameMonotonicity::AssumedMonotonic,
        mode: BlameMode::Binary,
        target: BlameTarget::Cycle {
            cycle_hash: "h".into(),
            nodes: vec![],
            match_mode: CycleMatchMode::Exact,
        },
        semantic_status: "unmeasured".into(),
        to_ref: "HEAD".into(),
        to_commit: "a".repeat(40),
        commits_in_range: 10,
        probes_used: 4,
        cache_hits: 0,
        introduction_kind: None,
        culprit: None,
        merge_commit: None,
        parent_commit: None,
        introducing_edges: (0..20)
            .map(|i| BlameEdgeEvidence {
                from: "a".into(),
                to: "b".into(),
                file: format!("src/very/long/path/module_{i}/file.ts"),
                line: i,
                raw: "import ".repeat(60),
            })
            .collect(),
        predecessor_cycle: None,
        transitions: vec![],
        uncertain_commits: vec![],
        gaps: (0..20)
            .map(|i| format!("gap {i}: {}", "x".repeat(200)))
            .collect(),
        evidence: GitHistoryEvidence::default(),
        limitations: vec!["static only".into()],
    };
    let bval = blame_value(&big_blame);
    let bstr = bval.to_string();
    assert!(bstr.len() <= MAX_RESPONSE_BYTES, "len={}", bstr.len());
    assert_eq!(bval["truncated"], true);
}
