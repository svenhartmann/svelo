//! Architecture tab, "ADR drift" page (R4).

use std::collections::HashMap;
use std::path::{Component, Path};

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrGuardAssessment, AdrGuardStatus, Config,
    Finding, Graph, Report,
};

use crate::tab_support::model;
use crate::ui::{ArcAdr, ArcAdrGuard, ArcAdrReport};

/// Run ADR-to-code drift analysis on the worker thread (pure `Send`).
pub(super) fn evaluate(
    root: &Path,
    config: &Config,
    graph: &Graph,
    report: &Report,
) -> AdrDriftReport {
    svelo_engine::analyze_adr_drift(root, config, graph, &report.findings)
}

/// Convert an [`AdrDriftReport`], configured decision links, and findings into the Slint model.
pub(super) fn build_model(
    root: &Path,
    config: &Config,
    drift: &AdrDriftReport,
    report: &Report,
) -> ArcAdrReport {
    let findings_by_id: HashMap<&str, &Finding> =
        report.findings.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut links_by_id: HashMap<String, Vec<&str>> = HashMap::new();
    for decision in &config.architecture.decisions {
        links_by_id
            .entry(adr_key(&decision.id))
            .or_default()
            .extend(decision.links.iter().map(String::as_str));
    }
    let decisions: Vec<ArcAdr> = drift
        .decisions
        .iter()
        .map(|d| adr_row(root, d, &links_by_id, &findings_by_id))
        .collect();
    let s = &drift.summary;
    ArcAdrReport {
        configured: s.total > 0 || !decisions.is_empty(),
        total: s.total as i32,
        enforced: s.enforced as i32,
        drifted: s.drifted as i32,
        paper_adr: s.paper_adr as i32,
        unmeasured: s.unmeasured as i32,
        superseded: s.superseded as i32,
        decisions: model(decisions),
    }
}

fn adr_key(id: &str) -> String {
    let t = id.trim();
    let num = t
        .get(..3)
        .filter(|h| h.eq_ignore_ascii_case("ADR"))
        .and_then(|_| t[3..].strip_prefix(['-', ' ']))
        .map_or(t, |r| r.trim_start_matches([' ', '-']));
    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
        let stripped = num.trim_start_matches('0');
        format!("ADR#{}", if stripped.is_empty() { "0" } else { stripped })
    } else {
        t.to_ascii_uppercase()
    }
}

fn adr_row(
    root: &Path,
    decision: &AdrAssessment,
    links: &HashMap<String, Vec<&str>>,
    findings_by_id: &HashMap<&str, &Finding>,
) -> ArcAdr {
    let adr_file = links
        .get(&adr_key(&decision.id))
        .and_then(|list| list.iter().find_map(|raw| safe_repo_file(root, raw)))
        .unwrap_or_default();
    let guards: Vec<ArcAdrGuard> = decision
        .guards
        .iter()
        .map(|g| guard_row(g, findings_by_id))
        .collect();
    ArcAdr {
        id: one_line(&decision.id).as_ref().into(),
        title: one_line(&decision.title).as_ref().into(),
        decision_status: one_line(&decision.decision_status).as_ref().into(),
        status: drift_status_str(decision.status).into(),
        adr_file: adr_file.into(),
        guards: model(guards),
    }
}

fn guard_row(guard: &AdrGuardAssessment, findings_by_id: &HashMap<&str, &Finding>) -> ArcAdrGuard {
    let evidence = guard.finding_ids.iter().find_map(|id| {
        findings_by_id
            .get(id.as_str())
            .and_then(|f| f.evidence.iter().find(|r| !r.file.is_empty()))
    });
    let (file, line, location) = match evidence {
        Some(r) => {
            let line = r.line.max(1);
            let display = one_line(&r.file);
            (r.file.clone(), line as i32, format!("{display}:{line}"))
        }
        None => (String::new(), 1, String::new()),
    };
    let reason = guard
        .reason
        .as_deref()
        .map(|r| one_line(r).into_owned())
        .unwrap_or_default();
    ArcAdrGuard {
        guard: one_line(&guard.guard).as_ref().into(),
        status: guard_status_str(guard.status).into(),
        reason: reason.into(),
        file: file.into(),
        line,
        location: location.into(),
    }
}

fn parse_rel_segments(raw: &str) -> Option<Vec<&str>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains("://") {
        return None;
    }
    let mut segments = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => segments.push(seg.to_str()?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!segments.is_empty()).then_some(segments)
}

fn safe_repo_file(root: &Path, raw: &str) -> Option<String> {
    let segments = parse_rel_segments(raw)?;
    if !std::fs::metadata(root).ok()?.is_dir() {
        return None;
    }
    let mut current = root.to_path_buf();
    let last = segments.len() - 1;
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = std::fs::symlink_metadata(&current).ok()?;
        let valid_kind = if idx < last {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if meta.file_type().is_symlink() || !valid_kind {
            return None;
        }
    }
    Some(segments.join("/"))
}

fn drift_status_str(status: AdrDriftStatus) -> &'static str {
    match status {
        AdrDriftStatus::Enforced => "enforced",
        AdrDriftStatus::Drifted => "drifted",
        AdrDriftStatus::PaperAdr => "paper_adr",
        AdrDriftStatus::Unmeasured => "unmeasured",
        AdrDriftStatus::Superseded => "superseded",
    }
}

fn guard_status_str(status: AdrGuardStatus) -> &'static str {
    match status {
        AdrGuardStatus::Enforced => "enforced",
        AdrGuardStatus::Violated => "violated",
        AdrGuardStatus::Unmeasured => "unmeasured",
        AdrGuardStatus::MissingRule => "missing_rule",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use slint::Model;
    use svelo_engine::core::{
        ADR_DRIFT_SCHEMA_VERSION, AdrAssessment, AdrDriftReport, AdrDriftStatus, AdrDriftSummary,
        AdrGuardAssessment, AdrGuardKind, AdrGuardStatus, ArchitectureDecision, Config, Finding,
        FindingKind, Ref, Report, Severity, Status, Summary,
    };

    use super::build_model;
    use crate::ui::{ArcAdr, ArcAdrGuard, ArcAdrReport};

    type FindingSpec<'a> = (&'a str, FindingKind, Option<(&'a str, u32)>);

    fn report_with(items: &[FindingSpec<'_>]) -> Report {
        let findings = items
            .iter()
            .map(|&(id, kind, ev)| Finding {
                kind,
                id: id.into(),
                severity: Severity::Error,
                message: Some("violation".into()),
                evidence: ev
                    .map(|(f, l)| Ref {
                        file: f.into(),
                        line: l,
                        raw: "use".into(),
                    })
                    .into_iter()
                    .collect(),
                nodes: Vec::new(),
                edge_count: 1,
                cycles_sampled: 0,
                sampling: None,
                suggested_cuts: Vec::new(),
            })
            .collect();
        Report {
            schema_version: 1,
            summary: Summary {
                nodes: 0,
                edges: 0,
                sccs: 0,
                largest_scc: 0,
                layer_violations: 0,
                status: Status::Pass,
                ccd: 0,
                acd: 0.0,
                nccd: 0.0,
            },
            config: BTreeMap::new(),
            findings,
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: None,
        }
    }

    fn drift_report(decisions: Vec<AdrAssessment>) -> AdrDriftReport {
        let mut summary = AdrDriftSummary {
            total: decisions.len(),
            ..Default::default()
        };
        for d in &decisions {
            match d.status {
                AdrDriftStatus::Enforced => summary.enforced += 1,
                AdrDriftStatus::Drifted => summary.drifted += 1,
                AdrDriftStatus::PaperAdr => summary.paper_adr += 1,
                AdrDriftStatus::Unmeasured => summary.unmeasured += 1,
                AdrDriftStatus::Superseded => summary.superseded += 1,
            }
        }
        AdrDriftReport {
            schema_version: ADR_DRIFT_SCHEMA_VERSION,
            summary,
            decisions,
        }
    }

    fn tr_texts(slint: &str) -> Vec<String> {
        let mut out = Vec::new();
        for rest in slint.split("@tr(\"").skip(1) {
            let mut s = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => s.extend(chars.next()),
                    c => s.push(c),
                }
            }
            if !s.is_empty() && !chars.as_str().trim_start().starts_with("=>") {
                out.push(s);
            }
        }
        out
    }

    // SPEC: R4
    #[test]
    fn empty_adr_drift_report_sets_unconfigured_and_zero_counts() {
        let drift = drift_report(Vec::new());
        let rep = report_with(&[]);
        let m: ArcAdrReport = build_model(Path::new("."), &Config::default(), &drift, &rep);
        assert!(!m.configured);
        assert_eq!(m.total, 0);
        assert_eq!(m.enforced, 0);
        assert_eq!(m.drifted, 0);
        assert_eq!(m.paper_adr, 0);
        assert_eq!(m.unmeasured, 0);
        assert_eq!(m.superseded, 0);
        assert_eq!(m.decisions.row_count(), 0);
    }

    // SPEC: R4
    #[test]
    fn all_five_adr_drift_statuses_and_summary_counts_are_mapped() {
        use AdrDriftStatus as DS;
        let buckets = [
            ("accepted", DS::Enforced, "enforced", 1usize),
            ("accepted", DS::Drifted, "drifted", 2),
            ("proposed", DS::PaperAdr, "paper_adr", 3),
            ("accepted", DS::Unmeasured, "unmeasured", 4),
            ("superseded", DS::Superseded, "superseded", 5),
        ];
        let mut decisions = Vec::new();
        let mut expected = Vec::new();
        for (dec_status, status, label, count) in buckets {
            for i in 0..count {
                decisions.push(AdrAssessment {
                    id: format!("ADR-{label}-{i}"),
                    title: format!("Title {label} {i}"),
                    decision_status: dec_status.into(),
                    status,
                    guards: Vec::new(),
                });
                expected.push(label);
            }
        }
        let drift = drift_report(decisions);
        let rep = report_with(&[]);
        let m = build_model(Path::new("."), &Config::default(), &drift, &rep);
        assert!(m.configured);
        assert_eq!(
            [
                m.total,
                m.enforced,
                m.drifted,
                m.paper_adr,
                m.unmeasured,
                m.superseded
            ],
            [15, 1, 2, 3, 4, 5]
        );
        let statuses: Vec<String> = m.decisions.iter().map(|d| d.status.into()).collect();
        assert_eq!(statuses, expected);
        let first: ArcAdr = m.decisions.row_data(0).expect("adr 0");
        assert_eq!(first.id, "ADR-enforced-0");
        assert_eq!(first.title, "Title enforced 0");
        assert_eq!(first.decision_status, "accepted");
        let last: ArcAdr = m.decisions.row_data(14).expect("adr 14");
        assert_eq!(last.decision_status, "superseded");
    }

    // SPEC: R4
    #[test]
    fn all_four_guard_statuses_preserve_guard_reason_and_status() {
        use AdrGuardKind as GK;
        use AdrGuardStatus as GS;
        let specs = [
            ("layer:domain", GK::Layer, GS::Enforced, None, "enforced"),
            (
                "dep:no-ui",
                GK::DependencyRule,
                GS::Violated,
                Some("2 hits"),
                "violated",
            ),
            (
                "rule:wmc",
                GK::FitnessRule,
                GS::Unmeasured,
                Some("no data"),
                "unmeasured",
            ),
            (
                "cypher:x",
                GK::CypherRule,
                GS::MissingRule,
                Some("missing"),
                "missing_rule",
            ),
        ];
        let guards = specs
            .iter()
            .map(|&(guard, kind, status, reason, _)| AdrGuardAssessment {
                guard: guard.into(),
                kind,
                target: guard.split_once(':').unwrap().1.into(),
                status,
                finding_ids: Vec::new(),
                reason: reason.map(str::to_string),
            })
            .collect();
        let drift = drift_report(vec![AdrAssessment {
            id: "ADR-0010".into(),
            title: "Guard states".into(),
            decision_status: "accepted".into(),
            status: AdrDriftStatus::Drifted,
            guards,
        }]);
        let rep = report_with(&[]);
        let m = build_model(Path::new("."), &Config::default(), &drift, &rep);
        let adr: ArcAdr = m.decisions.row_data(0).expect("adr 0");
        assert_eq!(adr.guards.row_count(), specs.len());
        for (idx, (guard, _, _, reason, expected_status)) in specs.into_iter().enumerate() {
            let g: ArcAdrGuard = adr.guards.row_data(idx).expect("guard");
            assert_eq!(g.guard, guard);
            assert_eq!(g.status, expected_status);
            assert_eq!(g.reason, reason.unwrap_or(""));
        }
    }

    // SPEC: R4
    #[test]
    fn guard_finding_join_populates_locations_and_falls_back_when_absent() {
        use FindingKind as FK;
        let report = report_with(&[
            (
                "layer-1",
                FK::LayerViolation,
                Some(("src/domain/order.rs", 42)),
            ),
            ("dep-0", FK::DependencyRule, Some(("src/ui/view.rs", 0))),
            ("scc-1", FK::Cycle, None),
        ]);
        let g_specs: [(&str, &[&str]); 4] = [
            ("layer:domain", &["layer-1"]),
            ("dep:no-ui", &["scc-1", "dep-0"]),
            ("rule:cycles", &["scc-1"]),
            ("rule:unknown", &["missing-finding"]),
        ];
        let guards = g_specs
            .into_iter()
            .map(|(guard, ids)| AdrGuardAssessment {
                guard: guard.into(),
                kind: AdrGuardKind::Layer,
                target: "domain".into(),
                status: AdrGuardStatus::Violated,
                finding_ids: ids.iter().map(|s| (*s).into()).collect(),
                reason: Some("1 violation".into()),
            })
            .collect();
        let drift = drift_report(vec![AdrAssessment {
            id: "ADR-0020".into(),
            title: "Join".into(),
            decision_status: "accepted".into(),
            status: AdrDriftStatus::Drifted,
            guards,
        }]);
        let m = build_model(Path::new("."), &Config::default(), &drift, &report);
        let adr: ArcAdr = m.decisions.row_data(0).expect("adr 0");
        let g0 = adr.guards.row_data(0).expect("g0");
        assert_eq!(g0.file, "src/domain/order.rs");
        assert_eq!(g0.line, 42);
        assert_eq!(g0.location, "src/domain/order.rs:42");
        let g1 = adr.guards.row_data(1).expect("g1");
        assert_eq!(g1.file, "src/ui/view.rs");
        assert_eq!(g1.line, 1);
        assert_eq!(g1.location, "src/ui/view.rs:1");
        for idx in [2, 3] {
            let g = adr.guards.row_data(idx).expect("empty guard");
            assert!(g.file.is_empty() && g.location.is_empty());
        }
    }

    // SPEC: R4
    #[test]
    fn adr_links_resolve_safe_repo_files_and_reject_escapes() {
        let outer = tempfile::tempdir().expect("temp dir");
        let secret = outer.path().join("secret.md");
        fs::write(&secret, "# secret\n").expect("secret");
        let root = outer.path().join("repo");
        fs::create_dir_all(root.join("docs/adr")).expect("adr dir");
        let valid_abs = root.join("docs/adr/0001-test.md");
        fs::write(&valid_abs, "# ADR-0001: Test\n").expect("valid");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&secret, root.join("docs/adr/escape.md")).expect("link");
            symlink(outer.path(), root.join("docs/linked")).expect("dir link");
        }
        let s_abs = secret.to_string_lossy().into_owned();
        let v_abs = valid_abs.to_string_lossy().into_owned();
        let ok_rel = "docs/adr/0001-test.md";
        let up_rel = "docs/adr/../adr/0001-test.md";
        let cases: [(&str, &[&str]); 7] = [
            ("ADR-0001", &["https://example.com/1", ok_rel]),
            ("ADR-0002", &["../secret.md", up_rel]),
            ("ADR-0003", &["/etc/passwd", &s_abs, &v_abs]),
            ("ADR-0004", &["docs/adr/missing.md"]),
            ("ADR-0005", &["docs/adr"]),
            ("ADR-0006", &["docs/adr/escape.md"]),
            ("ADR-0007", &["docs/linked/secret.md"]),
        ];
        let mut cfg = Config::default();
        let mut decisions = Vec::new();
        for (id, links) in cases {
            let links = links.iter().map(|s| (*s).into()).collect();
            cfg.architecture.decisions.push(ArchitectureDecision {
                id: id.into(),
                links,
                ..Default::default()
            });
            decisions.push(AdrAssessment {
                id: id.into(),
                title: id.into(),
                decision_status: "accepted".into(),
                status: AdrDriftStatus::PaperAdr,
                guards: Vec::new(),
            });
        }
        let m = build_model(&root, &cfg, &drift_report(decisions), &report_with(&[]));
        assert_eq!(m.decisions.row_data(0).expect("adr 0").adr_file, ok_rel);
        for idx in 1..7 {
            let row = m.decisions.row_data(idx).expect("rejected");
            assert!(row.adr_file.is_empty(), "{} got {:?}", row.id, row.adr_file);
        }
    }

    // SPEC: R4
    #[test]
    fn adr_slint_wiring_and_german_translations() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ui = root.join("../svelo-desktop-ui/ui");
        let adr_slint = fs::read_to_string(ui.join("architecture_adr.slint"))
            .expect("architecture_adr.slint must exist");
        let view_slint = fs::read_to_string(ui.join("architecture_view.slint"))
            .expect("architecture_view.slint must exist");
        let state_rs = fs::read_to_string(root.join("src/architecture_ui/state.rs"))
            .expect("architecture_ui/state.rs must exist");
        let decls = [
            "export component AdrPanel",
            "export struct ArcAdrReport",
            "export struct ArcAdr",
            "export struct ArcAdrGuard",
        ];
        for decl in decls {
            assert!(adr_slint.contains(decl), "missing `{decl}`");
        }
        assert!(view_slint.contains("architecture_adr.slint"));
        assert!(view_slint.contains("open-adr"));
        assert!(view_slint.contains("@tr(\"ADR drift\")"));
        assert!(state_rs.contains("SVELO_DESKTOP_ARC_ADR"));

        let mut texts = tr_texts(&adr_slint);
        assert!(texts.len() >= 10, "too few @tr strings");
        let required = [
            "Enforced",
            "Drifted",
            "Paper ADRs",
            "Unmeasured",
            "Superseded",
            "Violated",
            "Missing rule",
            "Configure ADRs in Settings",
            "Open ADR",
            "Open file",
        ];
        for label in required {
            assert!(texts.iter().any(|t| t == label), "missing @tr({label:?})");
        }
        texts.push("ADR drift".into());
        let po = crate::tab_support::texts_check::po_de();
        let missing: Vec<_> = texts
            .iter()
            .filter(|t| po.get(t.as_str()).is_none_or(|g| g.is_empty()))
            .collect();
        assert!(
            missing.is_empty(),
            "missing German translations: {missing:?}"
        );
    }

    fn strip_slint_comments(src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        let mut chars = src.chars().peekable();
        let mut in_str = false;
        while let Some(c) = chars.next() {
            if in_str {
                out.push(c);
                if c == '\\' {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else if c == '"' {
                    in_str = false;
                }
                continue;
            }
            if c == '"' {
                in_str = true;
                out.push(c);
            } else if c == '/' && chars.peek() == Some(&'/') {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            } else if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn compact(s: &str) -> String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn matching_brace(src: &str, open: usize) -> usize {
        let bytes = src.as_bytes();
        let mut depth = 0usize;
        let mut in_str = false;
        let mut i = open;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'{' if !in_str => depth += 1,
                b'}' if !in_str => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        panic!("unclosed `{{` at byte {open}");
    }

    fn brace_block<'a>(src: &'a str, needle: &str) -> &'a str {
        let at = src
            .find(needle)
            .unwrap_or_else(|| panic!("missing `{needle}` in architecture_adr.slint"));
        let open = src[at..]
            .find('{')
            .map(|i| at + i)
            .unwrap_or_else(|| panic!("missing `{{` after `{needle}`"));
        &src[open + 1..matching_brace(src, open)]
    }

    fn top_level_prop(body: &str, prop: &str) -> Option<String> {
        let prefix = format!("{prop}:");
        let bytes = body.as_bytes();
        let mut depth = 0usize;
        let mut in_str = false;
        let mut start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'{' if !in_str => depth += 1,
                b'}' if !in_str => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        start = i + 1;
                    }
                }
                b';' if !in_str && depth == 0 => {
                    let stmt = body[start..i].trim();
                    if let Some(rest) = stmt.strip_prefix(&prefix) {
                        return Some(rest.trim().to_string());
                    }
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    fn rectangle_blocks(src: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while let Some(rel) = src[pos..].find("Rectangle") {
            let start = pos + rel;
            let before_ok = start == 0
                || (!src.as_bytes()[start - 1].is_ascii_alphanumeric()
                    && src.as_bytes()[start - 1] != b'_');
            let after = start + "Rectangle".len();
            let rest = &src[after..];
            let trimmed = rest.trim_start();
            if before_ok && trimmed.starts_with('{') {
                let open = after + (rest.len() - trimmed.len());
                let close = matching_brace(src, open);
                out.push(&src[open + 1..close]);
                pos = open + 1;
            } else {
                pos = after;
            }
        }
        out
    }

    fn is_nonzero_px(val: &str) -> bool {
        let c = compact(val);
        !c.is_empty() && c != "0" && c != "0px" && c.contains("px")
    }

    fn is_absent_or_zero_px(prop: Option<String>) -> bool {
        match prop {
            None => true,
            Some(v) => {
                let c = compact(&v);
                c == "0" || c == "0px"
            }
        }
    }

    fn is_absent_or_transparent(prop: Option<String>) -> bool {
        match prop {
            None => true,
            Some(v) => v.trim() == "transparent",
        }
    }

    fn has_accent_strip(body: &str, dim_prop: &str, bg_needles: &[&str]) -> bool {
        rectangle_blocks(body).into_iter().any(|rect| {
            let dim_ok = top_level_prop(rect, dim_prop).is_some_and(|v| compact(&v) == "3px");
            let bg_ok = top_level_prop(rect, "background").is_some_and(|bg| {
                let t = bg.trim();
                !t.is_empty()
                    && t != "transparent"
                    && (bg_needles.is_empty() || bg_needles.iter().any(|n| t.contains(n)))
            });
            dim_ok && bg_ok
        })
    }

    // SPEC: R3
    #[test]
    fn adr_slint_elevates_summary_cards_styles_guards_and_keeps_outer_panel_shadow_free() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let raw = fs::read_to_string(root.join("../svelo-desktop-ui/ui/architecture_adr.slint"))
            .expect("architecture_adr.slint must exist");
        let src = strip_slint_comments(&raw);

        let pill = brace_block(&src, "component SummaryPill inherits Rectangle");
        assert_eq!(
            top_level_prop(pill, "background").as_deref(),
            Some("Theme.panel"),
            "ADR SummaryPill must elevate onto Theme.panel"
        );
        let pill_blur = top_level_prop(pill, "drop-shadow-blur")
            .expect("ADR SummaryPill must set drop-shadow-blur");
        assert!(
            is_nonzero_px(&pill_blur),
            "ADR SummaryPill drop-shadow-blur must be non-zero px, got: {pill_blur}"
        );
        let pill_shadow = top_level_prop(pill, "drop-shadow-color")
            .expect("ADR SummaryPill must set drop-shadow-color");
        assert!(
            pill_shadow.contains("Theme.card-shadow"),
            "ADR SummaryPill must use Theme.card-shadow, got: {pill_shadow}"
        );
        assert!(
            pill.contains("Theme.font-display"),
            "ADR SummaryPill must render its value with Theme.font-display"
        );
        assert!(
            has_accent_strip(pill, "height", &["tint"]),
            "ADR SummaryPill must render a 3px top accent strip using tint"
        );

        let card = brace_block(&src, "component AdrCard inherits Rectangle");
        assert_eq!(
            top_level_prop(card, "background").as_deref(),
            Some("Theme.panel"),
            "AdrCard must elevate onto Theme.panel"
        );
        assert_eq!(
            top_level_prop(card, "border-radius").as_deref(),
            Some("Theme.radius"),
            "AdrCard must use Theme.radius"
        );
        let card_blur =
            top_level_prop(card, "drop-shadow-blur").expect("AdrCard must set drop-shadow-blur");
        assert!(
            is_nonzero_px(&card_blur),
            "AdrCard drop-shadow-blur must be non-zero px, got: {card_blur}"
        );
        let card_shadow =
            top_level_prop(card, "drop-shadow-color").expect("AdrCard must set drop-shadow-color");
        assert!(
            card_shadow.contains("Theme.card-shadow"),
            "AdrCard must use Theme.card-shadow, got: {card_shadow}"
        );
        assert!(
            has_accent_strip(card, "width", &[]),
            "AdrCard must render a 3px left status accent bar"
        );
        for token in [
            "Theme.success",
            "Theme.danger",
            "Theme.warning",
            "Theme.border",
        ] {
            assert!(
                card.contains(token),
                "AdrCard missing status accent token `{token}`"
            );
        }

        let guard_box = brace_block(&src, "component GuardBox inherits Rectangle");
        assert_eq!(
            top_level_prop(guard_box, "background").as_deref(),
            Some("Theme.panel-2"),
            "GuardBox must sit on Theme.panel-2 inside elevated AdrCard"
        );
        for token in ["Badge", "Theme.mono-family", "@tr(\"Open file\")"] {
            assert!(
                guard_box.contains(token),
                "GuardBox missing required token `{token}`"
            );
        }

        let panel = brace_block(&src, "export component AdrPanel inherits Rectangle");
        assert!(
            is_absent_or_zero_px(top_level_prop(panel, "drop-shadow-blur")),
            "outer AdrPanel must not set outward drop-shadow-blur"
        );
        assert!(
            is_absent_or_transparent(top_level_prop(panel, "drop-shadow-color")),
            "outer AdrPanel must not set outward drop-shadow-color"
        );
    }
}
