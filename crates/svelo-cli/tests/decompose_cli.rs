use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn build_monolith_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "package.json",
        r#"{"name":"shop","version":"1.0.0","scripts":{"start":"node dist/index.js"},"dependencies":{"pg":"^8.0.0"}}"#,
    );
    write(
        root,
        ".github/CODEOWNERS",
        "/src/billing/ @team-billing\n/src/shipping/ @team-shipping\n",
    );
    write(
        root,
        "src/billing/a/invoice.ts",
        "import { Client } from 'pg';\n\
         import { ledger } from '../b/ledger';\n\
         import { pack } from '../../shipping/a/pack';\n\
         export async function bill(c: Client) {\n\
           await c.query('INSERT INTO orders (id) VALUES (1)');\n\
           return ledger() + pack();\n\
         }\n",
    );
    write(
        root,
        "src/billing/b/ledger.ts",
        "import { bill } from '../a/invoice';\n\
         export function ledger() { return bill ? 1 : 0; }\n",
    );
    write(
        root,
        "src/shipping/a/pack.ts",
        "import { Client } from 'pg';\n\
         import { track } from '../b/track';\n\
         export async function load(c: Client) {\n\
           return c.query('SELECT id FROM orders');\n\
         }\n\
         export function pack() { return track(); }\n",
    );
    write(
        root,
        "src/shipping/b/track.ts",
        "import { pack } from '../a/pack';\n\
         export function track() { return pack ? 1 : 0; }\n",
    );
    dir
}

fn svelo(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_svelo"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn decompose_text_and_deterministic_json_and_emit_ops_round_trip_to_simulate() {
    let dir = build_monolith_fixture();
    let root = dir.path().to_str().unwrap();

    // Text output shows hypothesis note, signals, modularity Q, Conway, shared-table warning, sim.
    let text_out = svelo(&["decompose", root, "--depth", "1", "--weight-tables", "0.05"]);
    assert!(
        text_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    assert!(text.contains("Structural hypotheses — not verified domain boundaries"));
    assert!(text.contains("Signals:"));
    assert!(text.contains("Modularity Q:"));
    assert!(text.contains("Conway's Law"));
    assert!(text.contains("Shared-table warnings"));
    assert!(text.contains("Full split simulation:"));

    // JSON output is byte-identical across 2 runs.
    let j1 = svelo(&["decompose", root, "--depth", "1", "--format", "json"]);
    let j2 = svelo(&["decompose", root, "--depth", "1", "--format", "json"]);
    assert!(j1.status.success());
    assert!(j2.status.success());
    assert_eq!(j1.stdout, j2.stdout, "JSON output must be byte-identical");
    let parsed: Value = serde_json::from_slice(&j1.stdout).unwrap();
    assert_eq!(parsed["kind"], "structural_hypothesis");
    assert_eq!(parsed["schema_version"], 1);

    // --emit-ops writes valid frozen SimOp JSON directly consumable by `svelo simulate`.
    let ops_file = dir.path().join("ops.json");
    let ops_str = ops_file.to_str().unwrap();
    let emit_out = svelo(&[
        "decompose",
        root,
        "--depth",
        "1",
        "--weight-tables",
        "0.05",
        "--emit-ops",
        ops_str,
    ]);
    assert!(
        emit_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&emit_out.stderr)
    );
    let ops_val: Value = serde_json::from_str(&fs::read_to_string(&ops_file).unwrap()).unwrap();
    assert!(ops_val.as_array().is_some_and(|a| !a.is_empty()));

    let sim_out = svelo(&["simulate", root, "--ops", ops_str, "--format", "json"]);
    assert!(
        sim_out.status.success(),
        "simulate stderr: {}",
        String::from_utf8_lossy(&sim_out.stderr)
    );
    let delta: Value = serde_json::from_slice(&sim_out.stdout).unwrap();
    assert!(delta["acd_before"].is_f64());
    assert!(delta["acd_after"].is_f64());
    assert!(delta["scc_count_before"].is_u64());
    assert!(delta["scc_count_after"].is_u64());
}

#[test]
fn decompose_rejects_foreign_format_unknown_cluster_and_honors_disable_flags() {
    let dir = build_monolith_fixture();
    let root = dir.path().to_str().unwrap();

    let bad_fmt = svelo(&["decompose", root, "--format", "mermaid"]);
    assert_eq!(bad_fmt.status.code(), Some(2));

    let bad_cluster = svelo(&["decompose", root, "--cluster", "bc-999"]);
    assert_eq!(bad_cluster.status.code(), Some(2));

    let disabled = svelo(&[
        "decompose",
        root,
        "--depth",
        "1",
        "--no-git",
        "--no-tables",
        "--no-ownership",
        "--format",
        "json",
    ]);
    assert!(disabled.status.success());
    let val: Value = serde_json::from_slice(&disabled.stdout).unwrap();
    let signals = val["signals"].as_array().unwrap();
    assert_eq!(signals[0]["effective_weight"], 1.0);
    for sig in signals.iter().take(4).skip(1) {
        assert_eq!(sig["status"], "disabled");
        assert_eq!(sig["effective_weight"], 0.0);
    }
}

fn write_rehome_clique(root: &Path, prefix: &str, legacy_dir: &str) {
    let m = [
        format!("{prefix}1"),
        format!("{prefix}2"),
        format!("{prefix}3"),
    ];
    for (i, cur) in m.iter().enumerate() {
        let o1 = &m[(i + 1) % 3];
        let o2 = &m[(i + 2) % 3];
        write(
            root,
            &format!("src/app/{cur}/a.ts"),
            &format!(
                "import {{ f as f1 }} from '../{o1}/a';\n\
                 import {{ f as f2 }} from '../{o2}/a';\n\
                 import {{ u }} from '../../{legacy_dir}/util/a';\n\
                 export const f = () => f1() + f2() + u();\n"
            ),
        );
        write(
            root,
            &format!("src/app/{cur}/b.ts"),
            "import { f } from './a';\nexport const g = () => f();\n",
        );
    }
    write(
        root,
        &format!("src/{legacy_dir}/util/a.ts"),
        &format!(
            "import {{ f as f1 }} from '../../app/{}/a';\n\
             import {{ f as f2 }} from '../../app/{}/a';\n\
             import {{ f as f3 }} from '../../app/{}/a';\n\
             export const u = () => f1() + f2() + f3();\n",
            m[0], m[1], m[2]
        ),
    );
    write(
        root,
        &format!("src/{legacy_dir}/util/b.ts"),
        "import { u } from './a';\nexport const ub = () => u();\n",
    );
}

#[test]
fn decompose_combined_rehome_emit_ops_avoids_cross_cluster_basename_collision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "svelo.toml", "[modules]\ndepth = 1\n");
    write_rehome_clique(root, "a", "leg1");
    write_rehome_clique(root, "b", "leg2");

    let root_str = root.to_str().unwrap();
    let ops_file = root.join("rehome-ops.json");
    let ops_str = ops_file.to_str().unwrap();

    let decomp = svelo(&[
        "decompose",
        root_str,
        "--format",
        "json",
        "--no-git",
        "--no-tables",
        "--no-ownership",
        "--ops-mode",
        "rehome",
        "--emit-ops",
        ops_str,
    ]);
    assert!(
        decomp.status.success(),
        "decompose stderr: {}",
        String::from_utf8_lossy(&decomp.stderr)
    );
    let report: Value = serde_json::from_slice(&decomp.stdout).unwrap();
    let clusters = report["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 2, "expected 2 clusters: {report}");
    let individual_rehome_ops: usize = clusters
        .iter()
        .map(|c| c["rehome_sim"]["ops"].as_array().unwrap().len())
        .sum();
    assert_eq!(
        individual_rehome_ops, 2,
        "both clusters should individually propose moving their util into app: {report}"
    );

    let sim = svelo(&["simulate", root_str, "--ops", ops_str, "--format", "json"]);
    assert!(
        sim.status.success(),
        "simulate must succeed with Exit 0 on emitted combined rehome ops, stderr: {}",
        String::from_utf8_lossy(&sim.stderr)
    );
    let delta: Value = serde_json::from_slice(&sim.stdout).unwrap();
    assert!(delta["acd_before"].is_f64());
    assert!(delta["acd_after"].is_f64());

    let emitted: Value = serde_json::from_str(&fs::read_to_string(&ops_file).unwrap()).unwrap();
    let emitted_ops = emitted.as_array().unwrap();
    assert_eq!(
        emitted_ops.len(),
        1,
        "combined rehome ops must drop colliding second basename move: {emitted}"
    );
}
