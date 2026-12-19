//! MCP incremental `check{changed: [...]}` support (ADR 0031 T06).

use std::path::Path;

use rmcp::ErrorData;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use svelo_engine::core::Finding;
use svelo_engine::{
    IncrementalCheckOptions, IncrementalStatus, check_changed_files, gate_fails, view_notes,
};

use crate::tools;

/// Input of the `check` tool (Kap. 10.2: `{ path?, use_baseline?, changed? }`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct CheckParams {
    /// Project root; defaults to the root given to the server. Relative
    /// paths resolve against that root and must stay inside it (F02).
    pub path: Option<String>,
    /// Accept baseline-recorded cycles (like `svelo check --baseline`).
    pub use_baseline: Option<bool>,
    /// Optional changed source file paths inside the root for fast
    /// incremental checking (ADR 0031).
    pub changed: Option<Vec<String>>,
}

/// Run incremental `check` for caller-supplied `changed` paths, strictly
/// validating every path inside the server root (F02) before reading anything.
pub(crate) fn run_check_changed(
    server_root: &Path,
    path: Option<&str>,
    changed: &[String],
    use_baseline: bool,
) -> Result<String, ErrorData> {
    let root = tools::resolve_root(server_root, path)?;
    let mut resolved = Vec::with_capacity(changed.len());
    for raw in changed {
        if raw.trim().is_empty() {
            return Err(tools::invalid_params("changed file path must not be empty"));
        }
        let checked = tools::resolve_file_in_root(&root, Path::new(raw), false)?;
        resolved.push(checked);
    }
    let loaded = tools::load_config_at(&root)?;
    let baseline = use_baseline
        .then(|| {
            let bpath = tools::resolve_file_in_root(
                &root,
                Path::new(&loaded.config.rules.baseline),
                false,
            )?;
            tools::read_baseline(&bpath)
        })
        .transpose()?;
    let notes = view_notes(&root, &loaded.config).map_err(tools::invalid_params)?;
    let opts = IncrementalCheckOptions::default();
    let result = check_changed_files(&root, &loaded, &resolved, &opts).map_err(|err| {
        ErrorData::internal_error(format!("incremental check failed: {err}"), None)
    })?;

    let fails = match result.status {
        IncrementalStatus::ColdCacheSkipped | IncrementalStatus::BudgetExceeded => false,
        _ => gate_fails(&result.findings, baseline.as_ref(), &notes),
    };
    let status = match result.status {
        IncrementalStatus::ColdCacheSkipped => "cold_cache_skipped",
        IncrementalStatus::BudgetExceeded => "budget_exceeded",
        _ if fails => "fail",
        _ => "pass",
    };

    let answer = json!({
        "status": status,
        "scope": result.scope,
        "semantic_status": result.semantic_status,
        "changed_files": result.changed_files,
        "counts": {
            "findings": result.findings.len(),
            "new": result.new_findings.len(),
            "touched": result.touched_findings.len(),
            "resolved": result.resolved_findings.len(),
            "diagnostics": result.diagnostics.len(),
        },
        "findings": result.findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "new_findings": result.new_findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "resolved_findings": result.resolved_findings.iter().map(compact_finding).collect::<Vec<_>>(),
        "diagnostics": result.diagnostics,
        "hint": result.hint,
        "elapsed_ms": result.elapsed_ms,
    });
    Ok(tools::guarded(&answer).to_string())
}

fn compact_finding(f: &Finding) -> Value {
    json!({
        "id": f.id,
        "kind": f.kind,
        "severity": f.severity,
        "nodes": f.nodes,
        "edge_count": f.edge_count,
        "message": f.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ErrorCode;

    #[test]
    fn check_changed_detects_new_cycle_and_enforces_f02() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
        std::fs::write(
            dir.path().join("src/app/one.ts"),
            "import { two } from '../lib/two';\nexport const one = two;\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/lib/two.ts"), "export const two = 2;\n").unwrap();
        std::fs::write(
            dir.path().join("svelo.toml"),
            "[project]\nsource_roots = [\"src\"]\nlanguages = [\"ts\"]\n[modules]\ndepth = 0\n",
        )
        .unwrap();

        // Warm cache via first incremental check (cold fallback).
        let clean = run_check_changed(dir.path(), None, &["src/lib/two.ts".into()], false).unwrap();
        assert!(clean.len() <= tools::MAX_RESPONSE_BYTES);
        let clean_v: Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(clean_v["status"], "pass");

        // Introduce cycle and re-check incrementally.
        std::fs::write(
            dir.path().join("src/lib/two.ts"),
            "import { one } from '../app/one';\nexport const two = one;\n",
        )
        .unwrap();
        let cyclic =
            run_check_changed(dir.path(), None, &["src/lib/two.ts".into()], false).unwrap();
        assert!(cyclic.len() <= tools::MAX_RESPONSE_BYTES);
        let v: Value = serde_json::from_str(&cyclic).unwrap();
        assert_eq!(v["status"], "fail");
        assert_eq!(v["scope"], "incremental_imports_only");
        assert_eq!(v["semantic_status"], "skipped_fast_hook");
        assert!(v["counts"]["new"].as_u64().unwrap() >= 1);

        // F02: path outside server root is rejected with INVALID_PARAMS.
        let err = run_check_changed(dir.path(), None, &["../escape.ts".into()], false).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }
}
