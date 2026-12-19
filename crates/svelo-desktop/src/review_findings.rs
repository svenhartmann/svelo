//! What View → Review decisions… shows of a review besides the decisions,
//! as the web viewer's assessment (`renderAssessment`): which findings a
//! search and status filter keep, and the report's impact, evidence gaps,
//! architecture questions and limits as plain lines. No window here.

use serde_json::Value;
use svelo_engine::{ReviewFinding, ReviewReport};

/// The status filter's entries, in the dialog's order.
pub const FILTERS: [&str; 5] = ["all", "open", "new", "accepted_risk", "fitness_rule"];

/// One project-relative source reference (`file:line`) attached to a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
}

/// Rule/pack badge for a `fitness_rule` finding (empty for other categories).
pub fn fitness_badge(f: &ReviewFinding) -> String {
    if f.category != "fitness_rule" {
        return String::new();
    }
    let rule_id = f
        .evidence
        .get("rule_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            f.id.strip_prefix("fitness:")
                .or_else(|| f.id.strip_prefix("fitness-unmeasured:"))
                .or_else(|| f.id.strip_prefix("fitness-empty-scope:"))
                .and_then(|rest| rest.split(':').next())
        })
        .unwrap_or("");
    if rule_id.is_empty() {
        "fitness".into()
    } else if rule_id.contains('/') {
        rule_id.to_string()
    } else if is_cypher_rule(f) {
        format!("cypher/{rule_id}")
    } else if is_service_self_call(f) {
        format!("service-self-call/{rule_id}")
    } else {
        format!("custom/{rule_id}")
    }
}

fn is_cypher_rule(f: &ReviewFinding) -> bool {
    f.evidence.get("rule_kind").and_then(Value::as_str) == Some("cypher")
        || f.title.starts_with("Cypher rule ")
        || f.evidence
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|m| m.starts_with("Cypher rule "))
}

fn is_service_self_call(f: &ReviewFinding) -> bool {
    f.evidence.get("rule_kind").and_then(Value::as_str) == Some("forbid_service_self_call")
        || f.title.contains("self-call")
        || f.evidence
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("self-call"))
}

/// Whether `f` is an unmeasured fitness-rule diagnostic (`fitness-unmeasured:*`).
pub fn is_unmeasured(f: &ReviewFinding) -> bool {
    f.id.starts_with("fitness-unmeasured:")
}

/// Whether accepting risk on `f` requires a non-empty ADR link (ADR 0032).
pub fn requires_adr_on_accept_risk(f: &ReviewFinding) -> bool {
    f.id.starts_with("fitness:")
}

/// Validate an `accept-risk` decision against ADR 0032 / ADR 0035 rules:
/// unmeasured/empty-scope fitness diagnostics cannot be accepted as risk, and
/// measured `fitness:*` findings (including `[[rules.cypher]]` and
/// `forbid_service_self_call`) always require a non-empty `adr_link`.
pub fn validate_accept_risk(f: &ReviewFinding, adr_link: &str) -> Result<(), &'static str> {
    if is_unmeasured(f) || f.id.starts_with("fitness-empty-scope:") {
        return Err(
            "Unmeasured or empty-scope fitness diagnostics cannot be suppressed with accept-risk.",
        );
    }
    if requires_adr_on_accept_risk(f) && adr_link.trim().is_empty() {
        return Err("Accepting risk on a fitness rule requires a non-empty ADR link (adr_link).");
    }
    Ok(())
}

/// Deduplicated `(file, line)` source references from a finding's evidence.
pub fn source_locations(f: &ReviewFinding) -> Vec<SourceLocation> {
    let mut out = Vec::new();
    let Some(items) = f.evidence.get("evidence").and_then(Value::as_array) else {
        return out;
    };
    for item in items {
        let Some(file) = item
            .get("file")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let line = item
            .get("line")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .max(1);
        let loc = SourceLocation {
            file: file.to_string(),
            line,
        };
        if !out.contains(&loc) {
            out.push(loc);
        }
    }
    if out.is_empty()
        && let Some(file) = f
            .evidence
            .get("file")
            .or_else(|| f.evidence.get("path"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        let line = f
            .evidence
            .get("line")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .max(1);
        out.push(SourceLocation {
            file: file.to_string(),
            line,
        });
    }
    out
}

/// Whether finding `f` matches `query` (finding, nodes, owner, source, rule/pack badge;
/// case-insensitive) and filter `filter` (index into [`FILTERS`]).
pub fn keeps(f: &ReviewFinding, query: &str, filter: usize) -> bool {
    let q = query.trim().to_lowercase();
    let owner = f.decision.as_ref().map_or("", |d| d.author.as_str());
    let badge = fitness_badge(f);
    let text = [
        f.title.as_str(),
        &f.category,
        &f.source_status,
        &f.id,
        &badge,
        owner,
    ]
    .into_iter()
    .chain(f.nodes.iter().map(String::as_str))
    .chain(f.suggested_owners.iter().map(String::as_str))
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase();
    let status = match FILTERS.get(filter).copied().unwrap_or("all") {
        "open" => !matches!(f.disposition.as_str(), "accepted_risk" | "not_observed"),
        "new" => f.change == "new",
        "accepted_risk" => f.disposition == "accepted_risk",
        "fitness_rule" => f.category == "fitness_rule",
        _ => true,
    };
    status && (q.is_empty() || text.contains(&q))
}

/// The indexes of the findings `query` and `filter` keep, in report order.
pub fn kept(r: &ReviewReport, query: &str, filter: usize) -> Vec<usize> {
    (0..r.findings.len())
        .filter(|&i| keeps(&r.findings[i], query, filter))
        .collect()
}

fn text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(text).collect()
}

fn count(v: &Value) -> i32 {
    v.as_i64().unwrap_or(0) as i32
}

/// The report's sections below the findings.
#[derive(Debug, Default, PartialEq)]
pub struct Overview {
    /// Open, accepted risks, evidence gaps.
    pub cards: [i32; 3],
    pub components: Vec<String>,
    pub files: Vec<String>,
    /// `suite / name · outcome`.
    pub tests: Vec<String>,
    pub test_status: String,
    /// `(source · status, reason)`.
    pub gaps: Vec<(String, String)>,
    /// `source · status · producer revision`.
    pub origin: Vec<String>,
    pub questions: Vec<String>,
    /// `id · title · status · chosen option`.
    pub decisions: Vec<String>,
    pub unmatched: i32,
    pub limits: Vec<String>,
}

pub fn overview(r: &ReviewReport) -> Overview {
    let s = &r.summary;
    let tests = &r.impact["tests"];
    let line = |parts: &[&Value]| {
        parts
            .iter()
            .map(|v| text(v))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    Overview {
        cards: [
            count(&s["open"]),
            count(&s["accepted_risk"]),
            count(&s["evidence_gaps"]),
        ],
        components: list(&r.impact["affected_components"]),
        files: list(&r.impact["affected_files"]),
        tests: tests["selected"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                format!(
                    "{} / {} · {}",
                    text(&t["suite"]),
                    text(&t["name"]),
                    text(&t["outcome"])
                )
            })
            .collect(),
        test_status: tests["status"].as_str().unwrap_or("").into(),
        gaps: r
            .gaps
            .iter()
            .map(|g| (line(&[&g["source"], &g["status"]]), text(&g["reason"])))
            .collect(),
        origin: r
            .evidence
            .iter()
            .map(|e| line(&[&e["source"], &e["status"], &e["producer_revision"]]))
            .collect(),
        questions: list(&r.architecture["questions"]),
        decisions: r.architecture["intent"]["decisions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| line(&[&d["id"], &d["title"], &d["status"], &d["chosen_option"]]))
            .collect(),
        unmatched: r.unmatched_decisions.len() as i32,
        limits: r.limitations.clone(),
    }
}

/// A finding's evidence as indented JSON.
pub fn evidence(f: &ReviewFinding) -> String {
    serde_json::to_string_pretty(&f.evidence).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_engine::core::{DecisionKind, ReviewDecision};

    fn finding(title: &str, change: &str, disposition: &str) -> ReviewFinding {
        ReviewFinding {
            id: title.into(),
            fingerprint: String::new(),
            category: "cycle".into(),
            severity: "error".into(),
            title: title.into(),
            nodes: vec!["src/app".into()],
            change: change.into(),
            source_status: "observed".into(),
            evidence: serde_json::json!({"members": ["a.ts", "b.ts"]}),
            suggested_owners: vec!["@team-app".into()],
            disposition: disposition.into(),
            decision: None,
        }
    }

    #[test]
    fn search_and_status_filter_keep_the_findings_the_web_kept() {
        let mut risk = finding("Cycle billing", "existing", "accepted_risk");
        risk.decision = Some(ReviewDecision {
            author: "Dana".into(),
            decision: DecisionKind::AcceptRisk,
            ..Default::default()
        });
        let fresh = finding("Layer breach", "new", "open");
        let gone = finding("Old cycle", "existing", "not_observed");
        let filter = |name| FILTERS.iter().position(|f| *f == name).unwrap();
        let keep = |f: &ReviewFinding, q, by| keeps(f, q, filter(by));
        assert!([&risk, &fresh, &gone].iter().all(|f| keep(f, "", "all")));
        assert_eq!(
            (
                keep(&risk, "", "open"),
                keep(&fresh, "", "open"),
                keep(&gone, "", "open")
            ),
            (false, true, false)
        );
        assert_eq!(
            (keep(&risk, "", "new"), keep(&fresh, "", "new")),
            (false, true)
        );
        assert_eq!(
            (
                keep(&risk, "", "accepted_risk"),
                keep(&fresh, "", "accepted_risk")
            ),
            (true, false)
        );
        assert!(keep(&risk, "dana", "all"), "owner of the decision");
        assert!(keep(&fresh, "TEAM-APP", "all"), "suggested owner");
        assert!(keep(&fresh, "src/app", "all"), "source node");
        assert!(!keep(&fresh, "billing", "all"));
        assert!(evidence(&fresh).contains("\"members\""));
    }

    #[test]
    fn fitness_findings_expose_badge_source_locations_unmeasured_and_filter() {
        let pack_finding = ReviewFinding {
            id: "fitness:clean-architecture/no-domain-to-infra:abc123".into(),
            fingerprint: "fp1".into(),
            category: "fitness_rule".into(),
            severity: "error".into(),
            title: "Domain must not import adapters".into(),
            nodes: vec!["src/domain/order.ts".into()],
            change: "new".into(),
            source_status: "analyzed".into(),
            evidence: serde_json::json!({
                "rule_id": "clean-architecture/no-domain-to-infra",
                "pack": "clean-architecture",
                "evidence": [
                    { "file": "src/domain/order.ts", "line": 4, "raw": "import '../adapters/db'" },
                    { "file": "src/domain/order.ts", "line": 4, "raw": "dup" }
                ]
            }),
            suggested_owners: vec![],
            disposition: "open".into(),
            decision: None,
        };
        let unmeasured = ReviewFinding {
            id: "fitness-unmeasured:max-wmc:ts".into(),
            category: "fitness_rule".into(),
            evidence: serde_json::json!({"rule_id": "max-wmc", "unmeasured": true}),
            ..pack_finding.clone()
        };
        let cycle = finding("Cycle", "existing", "open");

        let fitness_idx = FILTERS.iter().position(|f| *f == "fitness_rule").unwrap();
        assert!(keeps(&pack_finding, "", fitness_idx));
        assert!(keeps(&pack_finding, "clean-architecture", fitness_idx));
        assert!(!keeps(&cycle, "", fitness_idx));

        assert_eq!(
            fitness_badge(&pack_finding),
            "clean-architecture/no-domain-to-infra"
        );
        assert_eq!(fitness_badge(&unmeasured), "custom/max-wmc");
        assert_eq!(fitness_badge(&cycle), "");
        assert!(!is_unmeasured(&pack_finding));
        assert!(is_unmeasured(&unmeasured));
        assert!(requires_adr_on_accept_risk(&pack_finding));
        assert!(!requires_adr_on_accept_risk(&unmeasured));
        assert_eq!(
            source_locations(&pack_finding),
            vec![SourceLocation {
                file: "src/domain/order.ts".into(),
                line: 4,
            }]
        );
    }

    #[test]
    fn cypher_and_service_self_call_findings_expose_badges_jumps_and_adr_enforcement() {
        let cypher_measured = ReviewFinding {
            id: "fitness:no-domain-to-infra:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            fingerprint: "fp-cypher".into(),
            category: "fitness_rule".into(),
            severity: "error".into(),
            title: "Cypher rule \"no-domain-to-infra\" matched violation (from=domain, to=infra)".into(),
            nodes: vec!["domain".into(), "infra".into()],
            change: "new".into(),
            source_status: "analyzed".into(),
            evidence: serde_json::json!({
                "rule_id": "no-domain-to-infra",
                "evidence": [{ "file": "src/domain/order.ts", "line": 12, "raw": "from=domain, to=infra" }]
            }),
            suggested_owners: vec![],
            disposition: "open".into(),
            decision: None,
        };
        let cypher_unmeasured = ReviewFinding {
            id: "fitness-unmeasured:no-domain-to-infra".into(),
            fingerprint: "fp-cypher-unmeasured".into(),
            category: "fitness_rule".into(),
            severity: "info".into(),
            title: "Cypher rule \"no-domain-to-infra\" could not be evaluated: this build lacks '--features db' (LadybugDB store unavailable).".into(),
            nodes: vec![],
            change: "new".into(),
            source_status: "analyzed".into(),
            evidence: serde_json::json!({
                "rule_id": "no-domain-to-infra",
                "unmeasured": true
            }),
            suggested_owners: vec![],
            disposition: "open".into(),
            decision: None,
        };
        let self_call = ReviewFinding {
            id: "fitness:no-self-calls:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".into(),
            fingerprint: "fp-self-call".into(),
            category: "fitness_rule".into(),
            severity: "error".into(),
            title: "Rule \"no-self-calls\": service \"orders\" makes a http_call self-call; replace with an in-process call or extract shared logic.".into(),
            nodes: vec!["orders".into()],
            change: "new".into(),
            source_status: "analyzed".into(),
            evidence: serde_json::json!({
                "rule_id": "no-self-calls",
                "evidence": [{ "file": "services/orders/client.ts", "line": 19, "raw": "HTTP call to orders" }]
            }),
            suggested_owners: vec![],
            disposition: "open".into(),
            decision: None,
        };

        let fitness_idx = FILTERS.iter().position(|f| *f == "fitness_rule").unwrap();
        assert_eq!(fitness_badge(&cypher_measured), "cypher/no-domain-to-infra");
        assert_eq!(
            fitness_badge(&cypher_unmeasured),
            "cypher/no-domain-to-infra"
        );
        assert_eq!(fitness_badge(&self_call), "service-self-call/no-self-calls");
        assert!(keeps(&cypher_measured, "cypher", fitness_idx));
        assert!(keeps(&self_call, "service-self-call", fitness_idx));

        assert_eq!(
            source_locations(&cypher_measured),
            vec![SourceLocation {
                file: "src/domain/order.ts".into(),
                line: 12,
            }]
        );
        assert!(source_locations(&cypher_unmeasured).is_empty());
        assert_eq!(
            source_locations(&self_call),
            vec![SourceLocation {
                file: "services/orders/client.ts".into(),
                line: 19,
            }]
        );

        assert!(requires_adr_on_accept_risk(&cypher_measured));
        assert!(validate_accept_risk(&cypher_measured, "").is_err());
        assert!(validate_accept_risk(&cypher_measured, "docs/adr/0035.md").is_ok());

        assert!(is_unmeasured(&cypher_unmeasured));
        assert!(!requires_adr_on_accept_risk(&cypher_unmeasured));
        assert!(validate_accept_risk(&cypher_unmeasured, "docs/adr/0035.md").is_err());

        assert!(requires_adr_on_accept_risk(&self_call));
        assert!(validate_accept_risk(&self_call, "   ").is_err());
        assert!(validate_accept_risk(&self_call, "docs/adr/0035.md").is_ok());
    }
}
