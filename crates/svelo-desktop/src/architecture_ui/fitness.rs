//! Architecture tab, "Fitness rules" page: evaluates active fitness rule packs
//! and custom declarative rules (ADR 0032) and builds the Slint [`ArcFitness`]
//! view model.

use std::collections::BTreeSet;
use std::path::Path;

use svelo_engine::core::{
    Config, Finding, Graph, Report, Severity, builtin_packs, parse_pack_spec,
};

use crate::tab_support::model;
use crate::ui::{ArcFitness, ArcFitnessFinding, ArcFitnessPack};

/// Run fitness evaluation on the worker thread (pure `Send` result).
pub(super) fn evaluate(
    root: &Path,
    config: &Config,
    graph: &Graph,
    report: &Report,
) -> Result<Vec<Finding>, String> {
    if !config.rules.has_fitness_rules() {
        return Ok(Vec::new());
    }
    svelo_engine::evaluate_fitness_rules(root, config, graph, report).map_err(|e| e.to_string())
}

/// Convert the evaluated fitness findings + active configuration into the UI model.
pub(super) fn build_model(config: &Config, outcome: &Result<Vec<Finding>, String>) -> ArcFitness {
    let active_names: BTreeSet<&str> = config
        .rules
        .packs
        .iter()
        .filter_map(|spec| parse_pack_spec(spec).ok().map(|(name, _)| name))
        .collect();
    let packs: Vec<ArcFitnessPack> = builtin_packs()
        .iter()
        .map(|p| ArcFitnessPack {
            name: p.name.into(),
            active: active_names.contains(p.name),
            rules: p.rules.len() as i32,
            summary: p.summary.into(),
        })
        .collect();
    let (error, rows) = match outcome {
        Ok(list) => (String::new(), list.as_slice()),
        Err(err) => (err.clone(), &[][..]),
    };
    let mut error_count = 0i32;
    let mut warning_count = 0i32;
    let mut unmeasured_count = 0i32;
    let findings: Vec<ArcFitnessFinding> = rows
        .iter()
        .map(|f| {
            let unmeasured = svelo_engine::is_non_suppressible_fitness(&f.id);
            if unmeasured {
                unmeasured_count += 1;
            } else if f.severity == Severity::Error {
                error_count += 1;
            } else if f.severity == Severity::Warning {
                warning_count += 1;
            }
            finding_row(f, unmeasured)
        })
        .collect();
    ArcFitness {
        configured: config.rules.has_fitness_rules(),
        error: error.into(),
        active_packs: active_names.len() as i32,
        custom_rules: config.rules.custom.len() as i32,
        error_count,
        warning_count,
        unmeasured_count,
        packs: model(packs),
        findings: model(findings),
    }
}

fn finding_row(f: &Finding, unmeasured: bool) -> ArcFitnessFinding {
    let rule = rule_badge(&f.id);
    let severity = match f.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    let (file, line, location) = match f.evidence.first() {
        Some(r) if !r.file.is_empty() => {
            let line = r.line.max(1);
            (r.file.clone(), line as i32, format!("{}:{line}", r.file))
        }
        _ => (String::new(), 1, String::new()),
    };
    ArcFitnessFinding {
        id: f.id.as_str().into(),
        rule: rule.into(),
        severity: severity.into(),
        unmeasured,
        message: f.message.as_deref().unwrap_or(f.id.as_str()).into(),
        file: file.into(),
        line,
        location: location.into(),
    }
}

fn rule_badge(id: &str) -> String {
    let body = id
        .strip_prefix("fitness:")
        .or_else(|| id.strip_prefix("fitness-unmeasured:"))
        .or_else(|| id.strip_prefix("fitness-empty-scope:"))
        .and_then(|rest| rest.split(':').next())
        .unwrap_or("");
    if body.is_empty() {
        "fitness".into()
    } else if body.contains('/') {
        body.to_string()
    } else {
        format!("custom/{body}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn unconfigured_project_lists_all_builtin_packs_inactive() {
        let m = build_model(&Config::default(), &Ok(Vec::new()));
        assert!(!m.configured);
        assert_eq!(m.active_packs, 0);
        assert_eq!(m.packs.row_count(), builtin_packs().len());
        assert!(m.packs.iter().all(|p| !p.active && p.rules > 0));
        assert_eq!(m.findings.row_count(), 0);
    }

    #[test]
    fn configured_pack_and_findings_populate_counts_badges_and_locations() {
        let cfg: Config = toml::from_str(
            r#"
[rules]
packs = ["clean-architecture@1"]
"#,
        )
        .unwrap();
        let violation = Finding {
            kind: svelo_engine::core::FindingKind::FitnessRule,
            id: "fitness:clean-architecture/domain-isolation:abc".into(),
            severity: Severity::Error,
            nodes: vec!["src/domain/order.ts".into()],
            edge_count: 1,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
            evidence: vec![svelo_engine::core::Ref {
                file: "src/domain/order.ts".into(),
                line: 4,
                raw: "import '../infra/db'".into(),
            }],
            message: Some("Domain must not import infrastructure".into()),
        };
        let unmeasured = Finding {
            id: "fitness-unmeasured:max-wmc:ts".into(),
            evidence: Vec::new(),
            message: Some("WMC unmeasured".into()),
            ..violation.clone()
        };
        let m = build_model(&cfg, &Ok(vec![violation, unmeasured]));
        assert!(m.configured);
        assert_eq!(m.active_packs, 1);
        assert_eq!(m.error_count, 1);
        assert_eq!(m.unmeasured_count, 1);
        let clean = m
            .packs
            .iter()
            .find(|p| p.name == "clean-architecture")
            .expect("clean-architecture pack");
        assert!(clean.active);
        let first = m.findings.row_data(0).expect("violation");
        assert_eq!(first.rule, "clean-architecture/domain-isolation");
        assert_eq!(first.location, "src/domain/order.ts:4");
        assert!(!first.unmeasured);
        let second = m.findings.row_data(1).expect("unmeasured");
        assert_eq!(second.rule, "custom/max-wmc");
        assert!(second.unmeasured);
    }
}
