//! Quality-goal CI gate projection (`FindingKind::QualityGoal`), baseline
//! ratchet helpers, and bounded deterministic ID/message sanitization.
//!
//! Kept separate from `check_gate.rs` to stay within the module function
//! ceiling and avoid a file cycle (`check_gate` re-exports these symbols;
//! this module never imports `check_gate`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};
use svelo_analysis::Baseline;
use svelo_core::{
    Config, Finding, FindingKind, GoalAssessment, GoalThresholdBreach, Graph, Ref, Report, Severity,
};

/// Total cap on emitted `FindingKind::QualityGoal` findings per gate run.
pub const MAX_GOAL_GATE_FINDINGS: usize = 2_000;
const MAX_FINDINGS_PER_GOAL: usize = 500;
const MAX_SLUG_BYTES: usize = 80;
const MAX_SUFFIX_BYTES: usize = 200;
const MAX_DISPLAY_NAME_BYTES: usize = 160;
const MAX_REASON_BYTES: usize = 256;
const MAX_NODES_PER_FINDING: usize = 64;
const MAX_EVIDENCE_PER_FINDING: usize = 5;

/// Evaluate enforced quality goals (or all declared goals when `fail_all_goals`
/// is set) and project every matching finding and threshold breach into
/// deterministic `FindingKind::QualityGoal` error findings.
///
/// Fast-paths with zero work when no goal is enforced and `fail_all_goals` is
/// `false`.
pub fn goal_gate_findings(
    root: &Path,
    config: &Config,
    file_graph: &Graph,
    report: &Report,
    fail_all_goals: bool,
) -> Vec<Finding> {
    let goals = &config.architecture.goals;
    if goals.is_empty() || (!fail_all_goals && !goals.iter().any(|g| g.enforce)) {
        return Vec::new();
    }
    let by_id: HashMap<&str, &Finding> =
        report.findings.iter().map(|f| (f.id.as_str(), f)).collect();
    let assessments = crate::quality_goals::quality_goal_assessment(
        root,
        config,
        file_graph,
        &report.findings,
        report.review_kpis.as_ref(),
    );
    let mut emitter = GoalEmitter::new(&by_id);
    for (idx, (goal, assessment)) in goals.iter().zip(&assessments).enumerate() {
        if !(fail_all_goals || goal.enforce) {
            continue;
        }
        if emitter.is_full() {
            let remaining: usize = goals[idx..]
                .iter()
                .zip(&assessments[idx..])
                .filter(|(g, _)| fail_all_goals || g.enforce)
                .map(|(_, a)| a.findings.len() + a.threshold_breaches.len())
                .sum();
            emitter.add_omitted(remaining, true, false);
            break;
        }
        emitter.collect_goal(assessment);
    }
    emitter.finish()
}

/// The quality-goal finding ids `baseline write` records: every non-info
/// `FindingKind::QualityGoal` finding (`goal:*`).
pub fn baseline_goal_ids(findings: &[Finding]) -> BTreeSet<String> {
    findings
        .iter()
        .filter(|f| f.kind == FindingKind::QualityGoal && f.severity != Severity::Info)
        .map(|f| f.id.clone())
        .collect()
}

/// Baseline for enforced quality goals in `check`: suppresses baselined
/// `goal:*` findings and emits a `Severity::Info` note for each resolved
/// baselined finding.
pub fn apply_goal_baseline(findings: &mut Vec<Finding>, baseline: Option<&Baseline>) {
    let Some(baseline) = baseline else { return };
    let current = baseline_goal_ids(findings);
    findings
        .retain(|f| f.kind != FindingKind::QualityGoal || !baseline.quality_goals.contains(&f.id));
    findings.extend(baseline.quality_goals.difference(&current).map(|id| {
        let safe_id = sanitize_text(id, MAX_REASON_BYTES);
        let display_id = safe_id.replace('`', "'");
        goal_finding(
            safe_id,
            Severity::Info,
            Vec::new(),
            Vec::new(),
            format!("Fixed: `{display_id}` no longer occurs; remove it from the baseline."),
        )
    }));
}

struct GoalEmitter<'a> {
    by_id: &'a HashMap<&'a str, &'a Finding>,
    seen: HashSet<String>,
    out: Vec<Finding>,
    omitted: usize,
    hit_per_goal_cap: bool,
    hit_total_cap: bool,
}

impl<'a> GoalEmitter<'a> {
    fn new(by_id: &'a HashMap<&'a str, &'a Finding>) -> Self {
        Self {
            by_id,
            seen: HashSet::new(),
            out: Vec::new(),
            omitted: 0,
            hit_per_goal_cap: false,
            hit_total_cap: false,
        }
    }

    fn is_full(&self) -> bool {
        self.out.len() >= MAX_GOAL_GATE_FINDINGS
    }

    fn add_omitted(&mut self, count: usize, total_cap: bool, per_goal_cap: bool) {
        if count == 0 {
            return;
        }
        self.omitted = self.omitted.saturating_add(count);
        self.hit_total_cap |= total_cap;
        self.hit_per_goal_cap |= per_goal_cap;
    }

    fn collect_goal(&mut self, assessment: &GoalAssessment) {
        if assessment.findings.is_empty() && assessment.threshold_breaches.is_empty() {
            return;
        }
        if self.is_full() {
            self.add_omitted(
                assessment.findings.len() + assessment.threshold_breaches.len(),
                true,
                false,
            );
            return;
        }
        let slug = slugify_goal(&assessment.goal);
        let display = sanitize_text(&assessment.goal, MAX_DISPLAY_NAME_BYTES);
        let attr = assessment.attribute.map_or("unclassified", |a| a.as_str());
        self.collect_findings(assessment, &slug, &display, attr);
        self.collect_breaches(assessment, &slug, &display, attr);
    }

    fn collect_findings(
        &mut self,
        assessment: &GoalAssessment,
        slug: &str,
        display: &str,
        attr: &str,
    ) {
        let mut ids: Vec<&str> = assessment.findings.iter().map(String::as_str).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut emitted = 0usize;
        for (idx, finding_id) in ids.iter().enumerate() {
            if self.is_full() || emitted >= MAX_FINDINGS_PER_GOAL {
                let hit_total = self.is_full();
                self.add_omitted(ids.len() - idx, hit_total, !hit_total);
                break;
            }
            let suffix = sanitize_suffix(finding_id);
            let id = format!("goal:{slug}:{suffix}");
            let source = self.by_id.get(finding_id).copied();
            let nodes = source
                .map(|f| {
                    f.nodes
                        .iter()
                        .take(MAX_NODES_PER_FINDING)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let evidence = source
                .map(|f| {
                    f.evidence
                        .iter()
                        .take(MAX_EVIDENCE_PER_FINDING)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let reason = source
                .and_then(|f| f.message.as_deref())
                .filter(|m| !m.trim().is_empty())
                .map(|m| sanitize_text(m, MAX_REASON_BYTES))
                .unwrap_or_else(|| {
                    format!("finding {}", sanitize_text(finding_id, MAX_REASON_BYTES))
                });
            let message = format!("Goal \"{display}\" ({attr}): {reason}");
            if self.push_unique(id, nodes, evidence, message) {
                emitted += 1;
            }
        }
    }

    fn collect_breaches(
        &mut self,
        assessment: &GoalAssessment,
        slug: &str,
        display: &str,
        attr: &str,
    ) {
        if self.is_full() {
            self.add_omitted(assessment.threshold_breaches.len(), true, false);
            return;
        }
        let mut breaches: Vec<&GoalThresholdBreach> =
            assessment.threshold_breaches.iter().collect();
        breaches.sort_by(|a, b| a.metric.cmp(&b.metric));
        let mut emitted = 0usize;
        for (idx, breach) in breaches.iter().enumerate() {
            if self.is_full() || emitted >= MAX_FINDINGS_PER_GOAL {
                let hit_total = self.is_full();
                self.add_omitted(breaches.len() - idx, hit_total, !hit_total);
                break;
            }
            let suffix = sanitize_suffix(&breach.metric);
            let id = format!("goal:{slug}:{suffix}");
            let reason = sanitize_text(&breach.message, MAX_REASON_BYTES);
            let message = format!("Goal \"{display}\" ({attr}): {reason}");
            if self.push_unique(id, Vec::new(), Vec::new(), message) {
                emitted += 1;
            }
        }
    }

    fn push_unique(
        &mut self,
        id: String,
        nodes: Vec<String>,
        evidence: Vec<Ref>,
        message: String,
    ) -> bool {
        if self.is_full() {
            self.add_omitted(1, true, false);
            return false;
        }
        if !self.seen.insert(id.clone()) {
            return false;
        }
        self.out
            .push(goal_finding(id, Severity::Error, nodes, evidence, message));
        true
    }

    fn finish(mut self) -> Vec<Finding> {
        self.out
            .sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
        if self.omitted > 0 {
            let cap = match (self.hit_per_goal_cap, self.hit_total_cap) {
                (true, true) => {
                    format!("{MAX_FINDINGS_PER_GOAL} per goal / {MAX_GOAL_GATE_FINDINGS} total")
                }
                (true, false) => format!("{MAX_FINDINGS_PER_GOAL} per goal"),
                (false, _) => format!("{MAX_GOAL_GATE_FINDINGS}"),
            };
            self.out.push(goal_finding(
                "goal:overflow:truncated".into(),
                Severity::Info,
                Vec::new(),
                Vec::new(),
                format!(
                    "Quality goal gate output truncated at {cap}; {} additional findings omitted.",
                    self.omitted
                ),
            ));
        }
        self.out
    }
}

fn slugify_goal(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(MAX_SLUG_BYTES));
    let mut truncated = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if out.len() >= MAX_SLUG_BYTES {
                truncated = true;
                break;
            }
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') && out.len() < MAX_SLUG_BYTES {
            out.push('-');
        }
    }
    finish_id_segment(out, name, MAX_SLUG_BYTES, truncated, "goal-")
}

fn sanitize_suffix(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_SUFFIX_BYTES));
    let mut truncated = false;
    for ch in raw.chars() {
        let Some(byte) = map_suffix_char(ch, &out) else {
            continue;
        };
        if out.len() >= MAX_SUFFIX_BYTES {
            truncated = true;
            break;
        }
        out.push(byte);
    }
    finish_id_segment(out, raw, MAX_SUFFIX_BYTES, truncated, "")
}

fn map_suffix_char(ch: char, out: &str) -> Option<char> {
    if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '/') {
        return Some(ch);
    }
    if ch == '.' {
        return Some(if out.ends_with('.') { '-' } else { '.' });
    }
    (!out.is_empty() && !out.ends_with('-')).then_some('-')
}

fn finish_id_segment(
    mut out: String,
    raw: &str,
    max_bytes: usize,
    truncated: bool,
    empty_prefix: &str,
) -> String {
    let trimmed = out.trim_end_matches('-').len();
    out.truncate(trimmed);
    if out.is_empty() {
        return format!("{empty_prefix}{}", short_hash(raw));
    }
    if truncated {
        out.truncate(max_bytes.saturating_sub(9));
        let trimmed = out.trim_end_matches('-').len();
        out.truncate(trimmed);
        return format!("{out}-{}", short_hash(raw));
    }
    out
}

fn is_line_or_control(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{0085}' | '\u{2028}' | '\u{2029}')
}

fn sanitize_text(raw: &str, max_bytes: usize) -> String {
    let budget = max_bytes.saturating_sub(3);
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut truncated = false;
    for ch in raw.chars() {
        let cleaned = if is_line_or_control(ch) { ' ' } else { ch };
        if cleaned == ' ' && out.ends_with(' ') {
            continue;
        }
        if out.len() + cleaned.len_utf8() > budget {
            truncated = true;
            break;
        }
        out.push(cleaned);
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    if truncated {
        out.push('…');
    }
    out
}

fn short_hash(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn goal_finding(
    id: String,
    severity: Severity,
    nodes: Vec<String>,
    evidence: Vec<Ref>,
    message: String,
) -> Finding {
    Finding {
        kind: FindingKind::QualityGoal,
        id,
        severity,
        nodes,
        edge_count: 0,
        cycles_sampled: 0,
        sampling: None,
        suggested_cuts: Vec::new(),
        evidence,
        message: Some(message),
    }
}
