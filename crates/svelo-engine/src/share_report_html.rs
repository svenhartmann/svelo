//! Deterministic offline HTML report assembler (`svelo report --format html`,
//! Desktop File → Export → Interactive HTML report…, ADR 0030).
//!
//! Gathers all local analysis artefacts (`run.view`, DSM layout, SCCs, review
//! priorities, service topology, contracts, quality/security scans, structured
//! evidence gaps), strips accidental local root prefixes, and hands the
//! normalized view to [`svelo_report::render_html_report`]. Never invokes
//! `SystemTime::now()` or any network call.

mod evidence;
mod sections;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;

use svelo_analysis::{analyze_review, compute_metrics, dsm_layout, find_sccs};
use svelo_core::{
    CallAnalysis, Cut, DocLang, Graph, ModuleMetrics, ReviewReport, ReviewSources, ServiceTopology,
    SveloError, aggregate,
};
#[cfg(test)]
use svelo_core::{CanonicalPath, FindingKind, Report};
use svelo_report::{HtmlContractsInput, HtmlReportInput, render_html_report};

use crate::effective::AnalysisRun;
use evidence::{DeepEvidence, EvidenceInputs};
use sections::{
    PathSanitizer, RawScans, build_scans, collect_evidence_gaps, gather_contracts, gather_scans,
    sanitize_graph, sanitize_report, sanitize_topology,
};

struct ReportContext {
    review: Option<ReviewReport>,
    services: Option<ServiceTopology>,
    contracts: Option<HtmlContractsInput>,
    raw_scans: RawScans,
    deep: DeepEvidence,
}

/// Assemble and render the self-contained interactive HTML report for `run`.
pub fn share_report_html(
    root: &Path,
    run: &AnalysisRun,
    initial_lang: DocLang,
) -> Result<String, SveloError> {
    let sanitizer = PathSanitizer::new(root);
    let view = sanitize_graph(&run.view, &sanitizer);
    let report = sanitize_report(&run.report, &sanitizer);
    let (dsm_order, cyclic_set) = dsm_layout(&view);
    let cyclic_edges: BTreeSet<_> = cyclic_set.into_iter().collect();
    let sccs: Vec<_> = find_sccs(&view)
        .into_iter()
        .map(|s| (s.id, s.node_ids))
        .collect();
    let ctx = gather_report_context(root, run, &view, &sanitizer);
    let revision = crate::snapshot::git_sha(root);
    let commit_date = git_commit_date(root);
    let evidence_gaps = collect_evidence_gaps(
        &report,
        revision.as_deref(),
        ctx.review.as_ref(),
        ctx.services.as_ref(),
        &ctx.raw_scans,
    );
    let project = project_basename(root);
    let scope = format!(
        "source roots {}, modules at depth {}",
        run.config.project.source_roots.join(", "),
        run.config.modules.depth
    );
    let input = HtmlReportInput {
        project: &project,
        revision: revision.as_deref(),
        commit_date: commit_date.as_deref(),
        scope: &scope,
        initial_lang,
        view: &view,
        report: &report,
        dsm_order: &dsm_order,
        cyclic_edges: &cyclic_edges,
        sccs: &sccs,
        review: ctx.review.as_ref(),
        services: ctx.services.as_ref(),
        contracts: ctx.contracts.as_ref(),
        scans: build_scans(&ctx.raw_scans, &sanitizer),
        evidence_gaps: &evidence_gaps,
        hotspot_profiles: ctx.deep.hotspot_profiles.as_ref(),
        loop_depth: ctx.deep.loop_depth.as_ref(),
        dead_code: ctx.deep.dead_code.as_ref(),
        service_coupling: ctx.deep.service_coupling.as_ref(),
    };
    Ok(render_html_report(&input))
}

fn gather_report_context(
    root: &Path,
    run: &AnalysisRun,
    view: &Graph,
    sanitizer: &PathSanitizer,
) -> ReportContext {
    let review_sources = crate::review_sources::collect_review_sources(
        root,
        &run.config,
        (&run.graph, &run.source_names),
        &run.config.review.git_since,
    )
    .ok();
    let review = review_sources
        .as_ref()
        .and_then(|s| collect_review(run, view, s, sanitizer));
    let services =
        svelo_services::analyze_services_with_config(root, &run.config.services, Some(&run.graph))
            .ok()
            .map(|t| sanitize_topology(t, sanitizer));
    let contracts = services
        .as_ref()
        .map(|t| gather_contracts(root, t, sanitizer));
    let raw_scans = gather_scans(root, run);
    let calls = svelo_semantic::analyze_calls(root, &run.config);
    let calls_ref = calls_active(&calls).then_some(&calls);
    let file_metrics = review_sources
        .as_ref()
        .is_some_and(|s| !s.files.is_empty())
        .then(|| compute_file_metrics(&run.graph));
    let deep = DeepEvidence::gather(&EvidenceInputs {
        root,
        run,
        review_sources: review_sources.as_ref(),
        file_metrics: file_metrics.as_ref(),
        services: services.as_ref(),
        calls: calls_ref,
        sanitizer,
    });
    ReportContext {
        review,
        services,
        contracts,
        raw_scans,
        deep,
    }
}

/// Deterministic ISO-8601 commit timestamp (`git show -s --format=%cI HEAD`),
/// or `None` outside a Git repository. Never reads wall-clock time.
fn git_commit_date(root: &Path) -> Option<String> {
    let output = crate::git_cmd::git(root)
        .args(["show", "-s", "--format=%cI", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let date = String::from_utf8(output.stdout).ok()?;
    let trimmed = date.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn project_basename(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "project".to_string())
}

fn collect_review(
    run: &AnalysisRun,
    view: &Graph,
    sources: &ReviewSources,
    sanitizer: &PathSanitizer,
) -> Option<ReviewReport> {
    let mut review =
        analyze_review(&run.graph, view, sources, &run.config.review.entry_points).ok()?;
    review.git.message = review.git.message.map(|m| sanitizer.clean(&m));
    review.limitations = review
        .limitations
        .into_iter()
        .map(|l| sanitizer.clean(&l))
        .collect();
    Some(review)
}

fn calls_active(calls: &CallAnalysis) -> bool {
    !calls.classes.is_empty()
        || !calls.methods.is_empty()
        || !calls.analyzers.is_empty()
        || calls.status == "unavailable"
}

fn compute_file_metrics(graph: &Graph) -> BTreeMap<String, ModuleMetrics> {
    let file_view = aggregate(graph, &Cut::at_depth(graph, usize::MAX));
    let file_sccs = find_sccs(&file_view);
    compute_metrics(&file_view, &file_sccs)
}

#[cfg(test)]
mod decoupling_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use svelo_core::{
        Config, CycleSampling, Edge, Finding, Leak, Node, NodeId, NodeKind, Ref, ReviewKpis,
        SdpViolation, Severity, Status, Summary,
    };
    use svelo_report::HtmlReportPayload;
    use svelo_test_support::test_clock::{MIN_SMALL_SECS, fastest_pair};

    fn make_adversarial_run(root: &Path, modules: u32, edges_per_mod: u32) -> AnalysisRun {
        let root_str = root.to_string_lossy();
        let mut nodes = Vec::with_capacity(modules as usize);
        let mut edges = Vec::with_capacity((modules * edges_per_mod) as usize);
        for m in 0..modules {
            let suffix = if m == 0 {
                "</script><script>alert(1)</script><!--äöüß€🦀-->"
            } else {
                "ä€🦀"
            };
            nodes.push(Node {
                id: NodeId(m),
                name: format!("pkg/mod_{m:03}_{suffix}"),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
            for step in 1..=edges_per_mod {
                let to = (m + step) % modules;
                if to != m {
                    edges.push(Edge {
                        from: NodeId(m),
                        to: NodeId(to),
                        refs: vec![Ref {
                            file: format!("{root_str}/src/mod_{m:03}_ä€🦀.rs"),
                            line: step,
                            raw: "use crate::x; // <!-- & &#58; \r\n\u{2028}\u{2029}".into(),
                        }],
                        count: Some(1),
                    });
                }
            }
        }
        let evil = format!(
            "{root_str}/leak_ä€🦀.rs </script><script>x</script><!--\r\n\u{0085}\u{2028}\u{2029}\x00\x1b\x7f&&#58;javascript:alert(1)"
        );
        let view = Graph {
            schema_version: 1,
            root: root_str.into_owned(),
            nodes: nodes.clone(),
            edges,
            semantic: None,
            review_kpis: None,
        };
        let graph = Graph {
            schema_version: 1,
            root: String::new(),
            nodes,
            edges: Vec::new(),
            semantic: None,
            review_kpis: None,
        };
        let report = Report {
            schema_version: 1,
            summary: Summary {
                nodes: modules,
                edges: view.edges.len() as u32,
                sccs: 1,
                largest_scc: modules,
                layer_violations: 0,
                status: Status::Fail,
                ccd: u64::from(modules) * 2,
                acd: 2.0,
                nccd: 1.0,
            },
            config: BTreeMap::new(),
            findings: vec![Finding {
                kind: FindingKind::Cycle,
                id: "scc-0".into(),
                severity: Severity::Error,
                message: Some(evil.clone()),
                evidence: vec![Ref {
                    file: evil.clone(),
                    line: 7,
                    raw: evil.clone(),
                }],
                nodes: vec!["pkg/mod_000".into()],
                edge_count: 1,
                cycles_sampled: 1,
                sampling: Some(CycleSampling {
                    searched_from: None,
                    explored_edges: 1,
                    edge_budget: 1,
                    budget_exhausted: true,
                    length_limited: false,
                    cycle_limit_reached: false,
                    root_search_complete: false,
                    complete: false,
                }),
                suggested_cuts: Vec::new(),
            }],
            metrics: BTreeMap::new(),
            semantic: None,
            review_kpis: Some(ReviewKpis {
                sdp_violations: vec![SdpViolation {
                    from: "a".into(),
                    to: "b".into(),
                    i_from: Some(0.1),
                    i_to: Some(0.9),
                    evidence: vec![evil.clone()],
                }],
                leaks: vec![Leak {
                    from_file: evil.clone(),
                    symbol: "secret".into(),
                    in_file: evil,
                    evidence: vec![format!("{}/ev.rs:1", root.to_string_lossy())],
                }],
                ..ReviewKpis::default()
            }),
        };
        AnalysisRun {
            graph,
            report,
            config: Config::default(),
            view,
            warnings: Vec::new(),
            cache_hit: false,
            source_names: Default::default(),
        }
    }

    // SPEC: R6
    #[test]
    fn share_report_html_characterization_preserves_sanitizing_escaping_and_utf8() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("proj-ä€🦀-<img onerror=1>&<!--");
        std::fs::create_dir_all(&root).expect("mkdir");
        let run = make_adversarial_run(&root, 4, 2);

        let html1 = share_report_html(&root, &run, DocLang::En).expect("html 1");
        let html2 = share_report_html(&root, &run, DocLang::En).expect("html 2");
        assert_eq!(html1, html2, "HTML output must stay byte-identical");
        assert!(html1.len() < 2 * 1024 * 1024, "HTML exceeded 2 MiB budget");
        assert!(html1.contains("script-src 'sha256-"), "missing CSP hash");
        assert!(!html1.contains("http://") && !html1.contains("https://"));

        let raw_root = root.to_string_lossy();
        assert!(!html1.contains(&*raw_root), "raw root leaked into HTML");
        if let Ok(canon) = root.canonical() {
            assert!(
                !html1.contains(&*canon.to_string_lossy()),
                "canonical root leaked into HTML"
            );
        }

        let marker = "<script type=\"application/json\" id=\"svelo-data\">";
        let start = html1.find(marker).expect("data island") + marker.len();
        let end = html1[start..].find("</script>").expect("island end") + start;
        let island = &html1[start..end];
        for bad in [
            "</script>",
            "<script>",
            "<!--",
            "-->",
            "<",
            ">",
            "&",
            "\u{2028}",
            "\u{2029}",
        ] {
            assert!(!island.contains(bad), "unescaped {bad:?} in JSON island");
        }

        let t_start = html1.find("<title>").expect("title") + "<title>".len();
        let t_end = html1[t_start..].find("</title>").expect("title end") + t_start;
        let title = &html1[t_start..t_end];
        assert!(!title.contains("<img") && !title.contains("<!--"));
        assert!(title.contains("&lt;img") && title.contains("&amp;&lt;!--"));

        let payload: HtmlReportPayload =
            serde_json::from_str(island).expect("lossless JSON island parse");
        assert!(payload.meta.project.contains("ä€🦀"));
        let gap_codes: BTreeSet<&str> = payload
            .evidence_gaps
            .iter()
            .map(|g| g.code.as_str())
            .collect();
        for code in [
            "import_only",
            "no_git_history",
            "unmeasured_zones",
            "cycle_sampling_incomplete",
            "quality_not_imported",
            "security_not_scanned",
        ] {
            assert!(gap_codes.contains(code), "missing evidence gap {code}");
        }
    }

    // SPEC: R6
    #[test]
    fn share_report_html_characterization_scales_linearly_across_graph_and_path_axes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("scale-ä€🦀");
        std::fs::create_dir_all(&root).expect("mkdir");

        let small_run = make_adversarial_run(&root, 40, 4);
        let large_run = make_adversarial_run(&root, 160, 4);
        let (small_cpu, large_cpu) = fastest_pair(
            3,
            || {
                let html = share_report_html(&root, &small_run, DocLang::En).expect("small");
                std::hint::black_box(html.len());
            },
            || {
                let html = share_report_html(&root, &large_run, DocLang::En).expect("large");
                std::hint::black_box(html.len());
            },
        );
        assert!(
            small_cpu >= MIN_SMALL_SECS,
            "small CPU {small_cpu}s < floor"
        );
        let graph_ratio = large_cpu / small_cpu;
        assert!(
            graph_ratio < 12.0,
            "4x graph took {graph_ratio:.2}x CPU ({small_cpu:.4}s vs {large_cpu:.4}s)"
        );

        let sanitizer = PathSanitizer::new(&root);
        let seg = format!("{}/seg_ä€🦀/", root.to_string_lossy());
        let short_input = seg.repeat(600);
        let long_input = seg.repeat(1200);
        let (short_cpu, long_cpu) = fastest_pair(
            3,
            || {
                let mut acc = 0usize;
                for _ in 0..80 {
                    acc += sanitizer.clean(&short_input).len();
                }
                std::hint::black_box(acc);
            },
            || {
                let mut acc = 0usize;
                for _ in 0..80 {
                    acc += sanitizer.clean(&long_input).len();
                }
                std::hint::black_box(acc);
            },
        );
        assert!(
            short_cpu >= MIN_SMALL_SECS,
            "short path CPU {short_cpu}s < floor"
        );
        let path_ratio = long_cpu / short_cpu;
        assert!(
            path_ratio < 6.0,
            "2x path length took {path_ratio:.2}x CPU ({short_cpu:.4}s vs {long_cpu:.4}s)"
        );
        let cleaned = sanitizer.clean(&short_input);
        assert!(!cleaned.contains(&*root.to_string_lossy()) && cleaned.contains("ä€🦀"));
    }
}
