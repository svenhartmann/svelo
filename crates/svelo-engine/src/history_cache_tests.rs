use std::collections::BTreeMap;
use std::fs;

use svelo_core::{Config, Report, Status, Summary};

use crate::history_cache::{
    FRAMES_DIR, HISTORY_FRAME_SCHEMA_VERSION, HISTORY_ORIGIN_GIT, HistoryFrame, HistoryFrameEdge,
    HistoryFrameNode, MAX_FRAME_BYTES, SEMANTIC_STATUS_UNMEASURED, history_config_hash,
    history_frame_filename, history_snapshot_filename, load_history_snapshot_index,
    read_history_frame, read_history_frames, read_snapshots_for_config, write_history_frame,
    write_history_snapshot,
};
use crate::snapshot::{
    HistoryServicesSummary, Snapshot, read_snapshots, read_trend, write_snapshot,
};

fn minimal_report() -> Report {
    Report {
        semantic: None,
        review_kpis: None,
        schema_version: 1,
        summary: Summary {
            nodes: 4,
            edges: 5,
            sccs: 1,
            largest_scc: 2,
            layer_violations: 0,
            status: Status::Fail,
            ccd: 8,
            acd: 2.0,
            nccd: 1.0,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: BTreeMap::new(),
    }
}

fn history_snapshot(ts: u64, sha: &str, cfg_hash: &str) -> Snapshot {
    Snapshot {
        schema_version: 1,
        timestamp: ts,
        git_sha: sha.chars().take(7).collect(),
        nodes: 10,
        edges: 12,
        sccs: 1,
        largest_scc: 3,
        acd: 1.8,
        nccd: 0.9,
        cycle_hashes: vec!["h1".into()],
        origin: Some(HISTORY_ORIGIN_GIT.into()),
        commit_sha: Some(sha.into()),
        config_hash: Some(cfg_hash.into()),
        cyclic_nodes: Some(3),
        layer_violations: Some(1),
        semantic_status: Some(SEMANTIC_STATUS_UNMEASURED.into()),
        commit_subject: Some("add cycle".into()),
        services_summary: Some(HistoryServicesSummary {
            services: 2,
            service_edges: 1,
            shared_tables: 1,
            shared_table_names: vec!["orders".into()],
        }),
        ..Default::default()
    }
}

#[test]
fn manual_snapshot_json_omits_optional_history_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_snapshot(dir.path(), &minimal_report(), None).expect("write");
    let text = fs::read_to_string(&path).expect("read");
    for field in [
        "origin",
        "commit_sha",
        "config_hash",
        "cyclic_nodes",
        "layer_violations",
        "semantic_status",
        "commit_subject",
        "services_summary",
    ] {
        assert!(
            !text.contains(field),
            "manual snapshot must stay byte-identical and omit {field}: {text}"
        );
    }
}

#[test]
fn config_hash_is_stable_and_sensitive_to_policy_and_include_services() {
    let base = Config::default();
    let h1 = history_config_hash(&base, false);
    let h2 = history_config_hash(&base, false);
    assert_eq!(h1, h2);
    assert_eq!(h1.len(), 64);

    let with_services = history_config_hash(&base, true);
    assert_ne!(h1, with_services);

    let mut deeper = base.clone();
    deeper.modules.depth += 1;
    assert_ne!(h1, history_config_hash(&deeper, false));
}

#[test]
fn atomic_history_snapshots_deduplicate_merge_with_manual_and_filter_by_config() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_a = history_config_hash(&Config::default(), false);
    let cfg_b = history_config_hash(&Config::default(), true);
    let sha1 = "a".repeat(40);
    let sha2 = "b".repeat(40);

    let p1 = write_history_snapshot(dir.path(), &history_snapshot(100, &sha1, &cfg_a)).expect("w1");
    let p1_again =
        write_history_snapshot(dir.path(), &history_snapshot(100, &sha1, &cfg_a)).expect("w1b");
    assert_eq!(p1, p1_again, "re-run must not duplicate cache file");
    assert_eq!(
        p1.file_name().unwrap().to_str().unwrap(),
        history_snapshot_filename(100, "aaaaaaa", &cfg_a)
    );

    write_history_snapshot(dir.path(), &history_snapshot(200, &sha2, &cfg_b)).expect("w2");
    write_snapshot(dir.path(), &minimal_report(), Some("manual")).expect("manual");

    // Corrupt JSON must be ignored gracefully.
    fs::write(dir.path().join(".svelo/history/hist-150-bad.json"), "{nope").expect("corrupt");

    // read_snapshots and read_trend see manual + all parseable hist-*.json chronologically.
    let all = read_snapshots(dir.path());
    assert_eq!(all.len(), 3);
    assert_eq!(read_trend(dir.path(), 0).len(), 3);

    // Config-filtered view retains manual snapshots + matching config_hash only.
    let filtered = read_snapshots_for_config(dir.path(), &cfg_a);
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].commit_sha.as_deref(), Some(sha1.as_str()));
    assert_eq!(filtered[1].tag.as_deref(), Some("manual"));

    let index = load_history_snapshot_index(dir.path(), &cfg_a);
    assert_eq!(index.len(), 1);
    assert!(index.contains_key(&sha1));
}

#[test]
fn history_frames_persist_separately_and_are_ignored_by_read_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = history_config_hash(&Config::default(), false);
    let sha = "1234567890abcdef".repeat(2) + "12345678";
    let frame = HistoryFrame {
        schema_version: HISTORY_FRAME_SCHEMA_VERSION,
        commit_sha: sha.clone(),
        short_sha: sha[..7].to_string(),
        timestamp: 500,
        date: "2026-01-01".into(),
        config_hash: cfg.clone(),
        semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
        commit_subject: Some("init".into()),
        health_score: Some(85.0),
        sccs: 1,
        layer_violations: 0,
        nodes: vec![HistoryFrameNode {
            name: "app/a".into(),
            scc_id: Some("scc-1".into()),
            layer: Some("app".into()),
        }],
        edges: vec![HistoryFrameEdge {
            from: "app/a".into(),
            to: "app/b".into(),
            weight: 2,
            cyclic: true,
            layer_violation: false,
        }],
        cycle_hashes: vec!["c1".into()],
        truncated: false,
    };

    let path = write_history_frame(dir.path(), &frame).expect("write frame");
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        history_frame_filename(&sha, &cfg)
    );
    assert!(path.parent().unwrap().ends_with(FRAMES_DIR));

    // Corrupt frame file must be skipped.
    fs::write(
        dir.path().join(".svelo/history/frames/corrupt.json"),
        "not json",
    )
    .expect("corrupt frame");

    assert_eq!(
        read_history_frame(dir.path(), &sha, &cfg),
        Some(frame.clone())
    );
    assert_eq!(read_history_frames(dir.path(), &cfg), vec![frame]);
    assert!(
        read_snapshots(dir.path()).is_empty(),
        "read_snapshots must completely ignore frames/"
    );

    // Oversized frame (> 4 MiB) must be rejected.
    let huge = HistoryFrame {
        schema_version: HISTORY_FRAME_SCHEMA_VERSION,
        commit_sha: sha,
        short_sha: "1234567".into(),
        timestamp: 501,
        date: "2026-01-01".into(),
        config_hash: cfg,
        semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
        commit_subject: Some("x".repeat(MAX_FRAME_BYTES + 1024)),
        health_score: None,
        sccs: 0,
        layer_violations: 0,
        nodes: vec![],
        edges: vec![],
        cycle_hashes: vec![],
        truncated: false,
    };
    assert!(write_history_frame(dir.path(), &huge).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_on_svelo_history_and_frames_directories() {
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("outside");
    let cfg = history_config_hash(&Config::default(), false);
    let sha = "c".repeat(40);
    let snap = history_snapshot(100, &sha, &cfg);
    let frame = HistoryFrame {
        schema_version: HISTORY_FRAME_SCHEMA_VERSION,
        commit_sha: sha,
        short_sha: "ccccccc".into(),
        timestamp: 100,
        date: "2026-01-01".into(),
        config_hash: cfg,
        semantic_status: SEMANTIC_STATUS_UNMEASURED.into(),
        commit_subject: None,
        health_score: None,
        sccs: 0,
        layer_violations: 0,
        nodes: vec![],
        edges: vec![],
        cycle_hashes: vec![],
        truncated: false,
    };

    // 1. Symlinked .svelo
    let d1 = tempfile::tempdir().expect("d1");
    symlink(outside.path(), d1.path().join(".svelo")).expect("sym .svelo");
    assert!(write_history_snapshot(d1.path(), &snap).is_err());
    assert!(write_history_frame(d1.path(), &frame).is_err());

    // 2. Symlinked .svelo/history
    let d2 = tempfile::tempdir().expect("d2");
    fs::create_dir(d2.path().join(".svelo")).expect("mkdir");
    symlink(outside.path(), d2.path().join(".svelo/history")).expect("sym history");
    assert!(write_history_snapshot(d2.path(), &snap).is_err());
    assert!(write_history_frame(d2.path(), &frame).is_err());

    // 3. Symlinked .svelo/history/frames
    let d3 = tempfile::tempdir().expect("d3");
    fs::create_dir_all(d3.path().join(".svelo/history")).expect("mkdir");
    symlink(outside.path(), d3.path().join(".svelo/history/frames")).expect("sym frames");
    assert!(write_history_frame(d3.path(), &frame).is_err());
}
