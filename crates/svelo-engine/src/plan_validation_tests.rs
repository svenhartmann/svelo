//! Engine-level unit tests for `validate_project_plan`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use svelo_analysis::{PlanFindingKind, PlanStatus, SimOp};
use svelo_core::SveloError;

use crate::config::load_config;
use crate::effective::analyze_run;
use crate::pipeline::Level;
use crate::plan_validation::validate_project_plan;

fn write_project(dir: &Path, extra_toml: &str) {
    std::fs::create_dir_all(dir.join("src/app/billing")).unwrap();
    std::fs::create_dir_all(dir.join("src/domain/money")).unwrap();
    std::fs::write(
        dir.join("src/app/billing/a.ts"),
        "import { b } from './b';\nimport { money } from '../../domain/money/m';\nexport const a = () => b() + money();\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/app/billing/b.ts"),
        "export const b = () => 1;\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/domain/money/m.ts"),
        "export const money = () => 2;\n",
    )
    .unwrap();
    let base_toml = r#"
derive_layers = false

[project]
source_roots = ["src"]
languages = ["ts"]

[modules]
depth = 1

[[layers]]
name = "app"
contains = ["app/**"]
may_depend_on = ["domain"]

[[layers]]
name = "domain"
contains = ["domain/**"]
may_depend_on = []
"#;
    std::fs::write(dir.join("svelo.toml"), format!("{base_toml}\n{extra_toml}")).unwrap();
}

fn snapshot_dir(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

#[test]
fn validate_project_plan_passes_and_never_modifies_disk_or_graph() {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path(), "");
    let loaded = load_config(None, dir.path()).unwrap();
    let run = analyze_run(dir.path(), &loaded, Level::Module).unwrap();
    let graph_before = run.graph.clone();
    let disk_before = snapshot_dir(dir.path());

    let ops = vec![
        SimOp::AddNode {
            node: "app/billing/tax.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "app/billing/tax.ts".into(),
            to: "domain/money/m.ts".into(),
        },
    ];
    let result = validate_project_plan(&run.effective_config(), &run.graph, &ops).unwrap();
    assert_eq!(result.status, PlanStatus::Pass);
    assert!(result.introduced_findings.is_empty());
    assert_eq!(run.graph, graph_before);
    assert_eq!(snapshot_dir(dir.path()), disk_before);
}

#[test]
fn validate_project_plan_fails_on_declared_layer_violation() {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path(), "");
    let loaded = load_config(None, dir.path()).unwrap();
    let run = analyze_run(dir.path(), &loaded, Level::Module).unwrap();

    let ops = vec![
        SimOp::AddNode {
            node: "domain/money/bad.ts".into(),
            kind: None,
        },
        SimOp::AddEdge {
            from: "domain/money/bad.ts".into(),
            to: "app/billing/a.ts".into(),
        },
    ];
    let result = validate_project_plan(&run.effective_config(), &run.graph, &ops).unwrap();
    assert_eq!(result.status, PlanStatus::Fail);
    assert!(
        result
            .introduced_findings
            .iter()
            .any(|f| f.kind == PlanFindingKind::LayerViolation)
    );
}

#[test]
fn validate_project_plan_enforces_file_vs_module_deny_cycles() {
    let ops = vec![SimOp::AddEdge {
        from: "app/billing/b.ts".into(),
        to: "app/billing/a.ts".into(),
    }];

    let file_dir = tempfile::tempdir().unwrap();
    write_project(file_dir.path(), "[rules]\ndeny_cycles = \"file\"\n");
    let file_loaded = load_config(None, file_dir.path()).unwrap();
    let file_run = analyze_run(file_dir.path(), &file_loaded, Level::Module).unwrap();
    let file_res =
        validate_project_plan(&file_run.effective_config(), &file_run.graph, &ops).unwrap();
    assert_eq!(file_res.status, PlanStatus::Fail);
    assert!(
        file_res
            .introduced_findings
            .iter()
            .any(|f| f.kind == PlanFindingKind::FileCycle)
    );

    let mod_dir = tempfile::tempdir().unwrap();
    write_project(mod_dir.path(), "[rules]\ndeny_cycles = \"module\"\n");
    let mod_loaded = load_config(None, mod_dir.path()).unwrap();
    let mod_run = analyze_run(mod_dir.path(), &mod_loaded, Level::Module).unwrap();
    let mod_res = validate_project_plan(&mod_run.effective_config(), &mod_run.graph, &ops).unwrap();
    assert_eq!(mod_res.status, PlanStatus::Pass);
    assert!(mod_res.introduced_findings.is_empty());
}

#[test]
fn validate_project_plan_enforces_dependency_rules() {
    let dir = tempfile::tempdir().unwrap();
    write_project(
        dir.path(),
        r#"
[[dependency_rules]]
name = "billing-b-no-money"
from = ["app/billing/b.ts"]
to = ["domain/money/**"]
message = "Keep b pure."
"#,
    );
    let loaded = load_config(None, dir.path()).unwrap();
    let run = analyze_run(dir.path(), &loaded, Level::Module).unwrap();
    let ops = vec![SimOp::AddEdge {
        from: "app/billing/b.ts".into(),
        to: "domain/money/m.ts".into(),
    }];
    let result = validate_project_plan(&run.effective_config(), &run.graph, &ops).unwrap();
    assert_eq!(result.status, PlanStatus::Fail);
    assert!(
        result
            .introduced_findings
            .iter()
            .any(|f| f.kind == PlanFindingKind::DependencyRule)
    );
}

#[test]
fn validate_project_plan_enforces_review_gates() {
    let dir = tempfile::tempdir().unwrap();
    // Without layers and with deny_cycles = "off", only [review] gates can fail the plan.
    std::fs::create_dir_all(dir.path().join("src/a")).unwrap();
    std::fs::create_dir_all(dir.path().join("src/b")).unwrap();
    std::fs::write(
        dir.path().join("src/a/one.ts"),
        "import { two } from '../b/two';\nexport const one = () => two();\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/b/two.ts"),
        "export const two = () => 1;\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("svelo.toml"),
        "derive_layers = false\n[project]\nsource_roots = ['src']\nlanguages = ['ts']\n[modules]\ndepth = 0\n[rules]\ndeny_cycles = 'off'\n[review]\nmax_tangledness = 0.2\nmax_propagation_cost = 0.2\n",
    )
    .unwrap();

    let loaded = load_config(None, dir.path()).unwrap();
    let run = analyze_run(dir.path(), &loaded, Level::Module).unwrap();
    let ops = vec![SimOp::AddEdge {
        from: "b/two.ts".into(),
        to: "a/one.ts".into(),
    }];
    let result = validate_project_plan(&run.effective_config(), &run.graph, &ops).unwrap();
    assert_eq!(result.status, PlanStatus::Fail);
    assert_eq!(
        result.review_gates.breached_gates,
        vec!["max_propagation_cost", "max_tangledness"]
    );
    assert!((result.review_gates.tangledness_before - 0.0).abs() < 1e-12);
    assert!((result.review_gates.tangledness_after - 1.0).abs() < 1e-12);
}

#[test]
fn validate_project_plan_rejects_empty_ops() {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path(), "");
    let loaded = load_config(None, dir.path()).unwrap();
    let run = analyze_run(dir.path(), &loaded, Level::Module).unwrap();
    let err = validate_project_plan(&run.effective_config(), &run.graph, &[]).unwrap_err();
    assert!(matches!(err, SveloError::Analysis(_)), "{err}");
}
