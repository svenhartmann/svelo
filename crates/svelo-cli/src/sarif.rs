//! Minimal SARIF 2.1.0 rendering of a report's findings for `check --format sarif`.
use std::collections::BTreeMap;

use serde_json::{Value, json};
use svelo_engine::analysis::Baseline;
use svelo_engine::core::{Finding, FindingKind, Report, Severity};
use svelo_engine::{ViewNotes, accepted_by_baseline, accepted_by_note, note_value};

use crate::output::to_pretty_json;

/// Minimal inline SARIF 2.1.0 serializer over the report's findings
/// (T25 — deliberately hand-rolled, no third-party SARIF crate): one
/// run, one driver rule per distinct [`FindingKind`], one result per
/// finding. Findings name modules, not files, so members become
/// `logicalLocations` rather than physical artifact locations. Findings the
/// `baseline` or an intentional note accepts are reported as `note`: they
/// no longer fail the gate. Notes go to the result's `properties`
/// ([`annotate`]); notes on gaps without a finding to the run's.
pub(crate) fn to_sarif(
    report: &Report,
    source_paths: &BTreeMap<String, String>,
    baseline: Option<&Baseline>,
    notes: &ViewNotes,
) -> String {
    let mut rule_ids: Vec<String> = Vec::new();
    let results: Vec<Value> = report
        .findings
        .iter()
        .map(|finding| {
            let id = rule_id(finding);
            if !rule_ids.contains(&id) {
                rule_ids.push(id.clone());
            }
            let mut locations:Vec<_>=finding.evidence.iter().filter_map(|reference|{
                let path = source_paths.get(&reference.file).map(String::as_str).or_else(|| {
                    (matches!(finding.kind, FindingKind::FitnessRule | FindingKind::QualityGoal)
                        && !reference.file.is_empty())
                        .then_some(reference.file.as_str())
                })?;
                let uri:String=path.bytes().map(|byte|if byte.is_ascii_alphanumeric()||b"-._~/".contains(&byte){(byte as char).to_string()}else{format!("%{byte:02X}")}).collect();
                Some(json!({"physicalLocation":{"artifactLocation":{"uri":uri},"region":{"startLine":reference.line.max(1)}},"message":{"text":reference.raw}}))
            }).collect();
            if locations.is_empty(){locations=finding.nodes.iter().map(|node|json!({"logicalLocations":[{"name":node,"kind":"module"}]})).collect();}
            let mut result = json!({
                "ruleId": id,
                "level": if accepted_by_baseline(baseline, finding) || accepted_by_note(notes, finding) {
                    "note"
                } else {
                    sarif_level(finding.severity)
                },
                "message": {
                    "text": finding.message.clone().unwrap_or_else(||format!(
                        "{} {}: {}",
                        finding.id,
                        svelo_engine::core::finding_kind_name(finding.kind),
                        finding.nodes.join(", "),
                    )),
                },
                "locations": locations,
            });
            annotate(&mut result, finding, notes);
            result
        })
        .collect();
    let rules: Vec<Value> = rule_ids
        .iter()
        .map(|id| {
            json!({
                "id": id,
                "name": id.rsplit('/').next().unwrap_or(id),
                "shortDescription": { "text": id },
            })
        })
        .collect();
    let mut doc = json!({
        "version": "2.1.0",
        "$schema": "https://raw.githubusercontent.com/oasis-tcs/sarif-spec/main/sarif-2.1/schema/sarif-schema-2.1.0.json",
        "runs": [{
            "properties": {
                "semantic": report.semantic,
                "absence_of_cycles_proven": false,
                "dependency_scope": "Imports plus compiler-resolved calls and inheritance; type-only references are not covered. No detected cycles is not proof of an acyclic codebase.",
            },
            "tool": {
                "driver": {
                    "name": "svelo",
                    "version": env!("CARGO_PKG_VERSION"),
                    "rules": rules,
                },
            },
            "results": results,
        }],
    });
    let gaps = svelo_engine::noted_gaps_value(notes);
    if gaps.as_array().is_some_and(|g| !g.is_empty()) {
        doc["runs"][0]["properties"]["noted_gaps"] = gaps;
    }
    to_pretty_json(&doc)
}

/// The finding's note in `properties`; an intentional one that accepts the
/// finding also suppresses the result (kind `external`, the note as
/// justification), as a reviewer's decision outside the code.
fn annotate(result: &mut Value, finding: &Finding, notes: &ViewNotes) {
    let Some(d) = notes.get(&finding.id) else {
        return;
    };
    result["properties"] = json!({ "note": note_value(d) });
    if accepted_by_note(notes, finding) {
        result["suppressions"] = json!([{ "kind": "external", "justification": d.note }]);
    }
}

/// The SARIF rule id for a finding: one per kind, one per convention
/// (`svelo/convention/<rule>` from the id `view-<rule>:…`).
fn rule_id(finding: &Finding) -> String {
    let id = match finding.kind {
        FindingKind::Cycle => "svelo/cycle",
        FindingKind::LayerViolation => "svelo/layer-violation",
        FindingKind::MetricThreshold => "svelo/metric-threshold",
        FindingKind::LayerUnranked => "svelo/layer-unranked",
        FindingKind::DependencyRule => "svelo/dependency-rule",
        FindingKind::OwnershipRule => "svelo/ownership-rule",
        FindingKind::Orphan => "svelo/orphan",
        FindingKind::TargetArchitecture => "svelo/target-architecture",
        FindingKind::License => "svelo/license",
        FindingKind::SearchQuality => {
            let rule = finding.id.strip_prefix("es-").unwrap_or(&finding.id);
            return format!(
                "svelo/search-quality/{}",
                rule.split(':').next().unwrap_or(rule)
            );
        }
        FindingKind::Convention => {
            let rule = finding.id.strip_prefix("view-").unwrap_or(&finding.id);
            return format!(
                "svelo/convention/{}",
                rule.split(':').next().unwrap_or(rule)
            );
        }
        FindingKind::FitnessRule => {
            let rest = finding
                .id
                .strip_prefix("fitness:")
                .or_else(|| finding.id.strip_prefix("fitness-unmeasured:"))
                .or_else(|| finding.id.strip_prefix("fitness-empty-scope:"))
                .unwrap_or(&finding.id);
            return format!("svelo/fitness/{}", rest.split(':').next().unwrap_or(rest));
        }
        FindingKind::QualityGoal => {
            let rest = finding.id.strip_prefix("goal:").unwrap_or(&finding.id);
            let slug = rest.split(':').next().unwrap_or(rest);
            let slug = if slug.is_empty() { "unknown" } else { slug };
            return format!("svelo/quality-goal/{slug}");
        }
    };
    id.to_string()
}

/// Severity → SARIF result level.
fn sarif_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "note",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{Ref, Status, Summary};

    fn empty_report(findings: Vec<Finding>) -> Report {
        Report {
            schema_version: 1,
            summary: Summary {
                nodes: 2,
                edges: 1,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Fail,
                ccd: 1,
                acd: 0.5,
                nccd: 0.5,
            },
            config: BTreeMap::new(),
            findings,
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        }
    }

    fn fitness_finding(
        id: &str,
        severity: Severity,
        message: &str,
        nodes: Vec<&str>,
        evidence: Vec<Ref>,
    ) -> Finding {
        Finding {
            kind: FindingKind::FitnessRule,
            id: id.into(),
            severity,
            nodes: nodes.into_iter().map(Into::into).collect(),
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: Vec::new(),
            evidence,
            message: Some(message.into()),
        }
    }

    #[test]
    fn sarif_renders_cypher_constraint_and_unmeasured_findings() {
        let sha = "a".repeat(64);
        let findings = vec![
            fitness_finding(
                &format!("fitness:no-domain-to-infra:{sha}"),
                Severity::Error,
                "Domain must not depend on infra (a.name=domain, b.name=infra)",
                vec!["domain", "infra"],
                vec![],
            ),
            fitness_finding(
                &format!("fitness:deep-inheritance:{sha}"),
                Severity::Warning,
                "Inheritance depth exceeds 1 (sub.name=VipOrder)",
                vec!["VipOrder"],
                vec![Ref {
                    file: "src/orders.py".into(),
                    line: 9,
                    raw: "sub.name=VipOrder".into(),
                }],
            ),
            fitness_finding(
                "fitness-unmeasured:strict-cypher",
                Severity::Info,
                "Cypher rule \"strict-cypher\" requires --features db.",
                vec![],
                vec![],
            ),
        ];

        let raw = to_sarif(
            &empty_report(findings),
            &BTreeMap::new(),
            None,
            &ViewNotes::new(),
        );
        let doc: Value = serde_json::from_str(&raw).expect("valid sarif json");
        let results = doc["runs"][0]["results"].as_array().expect("results");
        assert_eq!(results.len(), 3);

        // 1. Module-level Cypher finding with empty evidence uses logicalLocations.
        assert_eq!(results[0]["ruleId"], "svelo/fitness/no-domain-to-infra");
        assert_eq!(results[0]["level"], "error");
        assert!(
            results[0]["message"]["text"]
                .as_str()
                .unwrap()
                .contains("Domain must not depend on infra")
        );
        assert_eq!(
            results[0]["locations"][0]["logicalLocations"][0]["name"],
            "domain"
        );

        // 2. Rich-graph Cypher finding with file:line evidence emits physicalLocation.
        assert_eq!(results[1]["ruleId"], "svelo/fitness/deep-inheritance");
        assert_eq!(results[1]["level"], "warning");
        assert_eq!(
            results[1]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "src/orders.py"
        );
        assert_eq!(
            results[1]["locations"][0]["physicalLocation"]["region"]["startLine"],
            9
        );

        // 3. Slim-build unmeasured finding renders cleanly with empty locations and rule id.
        assert_eq!(results[2]["ruleId"], "svelo/fitness/strict-cypher");
        assert_eq!(results[2]["level"], "note");
        assert!(results[2]["locations"].as_array().unwrap().is_empty());

        let rules = doc["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .expect("driver rules");
        let rule_ids: Vec<&str> = rules.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(
            rule_ids,
            [
                "svelo/fitness/no-domain-to-infra",
                "svelo/fitness/deep-inheritance",
                "svelo/fitness/strict-cypher",
            ]
        );
    }

    fn quality_goal_finding(id: &str, message: &str, nodes: Vec<&str>) -> Finding {
        Finding {
            kind: FindingKind::QualityGoal,
            id: id.into(),
            severity: Severity::Error,
            message: Some(message.into()),
            evidence: vec![],
            nodes: nodes.into_iter().map(Into::into).collect(),
            edge_count: 0,
            cycles_sampled: 0,
            sampling: None,
            suggested_cuts: vec![],
        }
    }

    #[test]
    fn sarif_renders_quality_goal_findings_and_respects_baseline_and_notes() {
        let report = empty_report(vec![
            quality_goal_finding(
                "goal:maintainability:scc-1",
                "Goal \"Maintainability\" (maintainability): cycle scc-1",
                vec!["domain", "infra"],
            ),
            quality_goal_finding(
                "goal:low-latency:p95_latency_ms",
                "Goal \"Low Latency\" (performance_efficiency): 420 > 250",
                vec![],
            ),
        ]);
        let raw = to_sarif(&report, &BTreeMap::new(), None, &ViewNotes::new());
        let doc: Value = serde_json::from_str(&raw).expect("valid sarif");
        let results = doc["runs"][0]["results"].as_array().expect("results");
        assert_eq!(results[0]["ruleId"], "svelo/quality-goal/maintainability");
        assert_eq!(results[0]["level"], "error");
        assert_eq!(
            results[0]["locations"][0]["logicalLocations"][0]["name"],
            "domain"
        );
        assert_eq!(results[1]["ruleId"], "svelo/quality-goal/low-latency");
        assert_eq!(results[1]["level"], "error");
        assert!(results[1]["locations"].as_array().unwrap().is_empty());

        let baseline = Baseline {
            schema_version: 1,
            quality_goals: ["goal:maintainability:scc-1".into()].into(),
            ..Baseline::default()
        };
        let mut notes = ViewNotes::new();
        notes.insert(
            "goal:low-latency:p95_latency_ms".into(),
            svelo_engine::core::ReviewDecision {
                id: "d1".into(),
                finding_ref: "goal:low-latency:p95_latency_ms".into(),
                decision: svelo_engine::core::DecisionKind::AcceptRisk,
                adr_link: Some("docs/adr/0003.md".into()),
                note: "waived".into(),
                author: "alice".into(),
                ts: "2026-12-26T00:00:00Z".into(),
                ..Default::default()
            },
        );
        let suppressed_raw = to_sarif(&report, &BTreeMap::new(), Some(&baseline), &notes);
        let suppressed: Value = serde_json::from_str(&suppressed_raw).expect("valid sarif");
        let sres = suppressed["runs"][0]["results"].as_array().unwrap();
        assert_eq!(sres[0]["level"], "note");
        assert_eq!(sres[1]["level"], "note");
        assert_eq!(sres[1]["suppressions"][0]["kind"], "external");
    }
}
