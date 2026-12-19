//! UI Screens, Roles/Access policies, and Test-evidence correlation (ADR 0028, Ticket 04).
use crate::impact::graph_builder::{ImpactGraph, file_id};
use crate::impact::target::canonical_endpoint_id;
use crate::test_evidence::{TestEvidenceReport, test_impact};
use svelo_core::{
    ChainFrom, EdgeProvenance, Graph, ImpactEdgeRelation, ImpactEvidence, ImpactGap, ImpactGapKind,
    ImpactLayer, ImpactNodeKind, Origin, Target, UiFlow, access_chain, enforced_at,
    join_actions_to_endpoints, layer_text, normalize_path_pattern, state_text,
};

/// Optional inputs consumed by the UI, Access-Policy, and Test correlator.
#[derive(Debug, Default)]
pub struct UiTestInput<'a> {
    pub ui_flow: Option<&'a UiFlow>,
    pub graph: Option<&'a Graph>,
    pub tests: Option<&'a TestEvidenceReport>,
}

/// Correlates endpoints ↔ UI screens, navigation transitions, role policies,
/// and source files ↔ JUnit test evidence, with honest gaps for missing/stale data.
pub fn correlate_ui_and_tests(out: &mut ImpactGraph, input: &UiTestInput<'_>) {
    if let Some(flow) = input.ui_flow {
        let mut ui = UiAccessCorrelator { out };
        ui.correlate_screens_and_actions(flow);
        ui.correlate_transitions(flow);
        ui.correlate_access_policies(flow);
        ui.collect_ui_gaps(flow);
    }
    let mut tests = TestCorrelator { out };
    tests.correlate(input.graph, input.tests);
}

struct UiAccessCorrelator<'a> {
    out: &'a mut ImpactGraph,
}

impl UiAccessCorrelator<'_> {
    fn correlate_screens_and_actions(&mut self, flow: &UiFlow) {
        for scr in &flow.screens {
            let sid = self.out.ensure_node(
                &format!("screen:{}", scr.id),
                ImpactNodeKind::Screen,
                scr.name.clone(),
                Some(scr.file.clone()),
                Some(scr.line),
            );
            if let Some(route) = &scr.route {
                self.out.set_metadata(sid, "route", route.clone());
            }
        }
        for (action, endpoints) in join_actions_to_endpoints(flow) {
            let screen_ids = resolve_origin_screens(flow, &action.screen);
            let ev = Some(ImpactEvidence {
                file: action.file.clone(),
                line: Some(action.line),
                detail: action.trigger.clone().unwrap_or_else(|| "ui action".into()),
                project: None,
            });
            for ep in endpoints {
                let ep_idx = self.out.ensure_node(
                    &canonical_endpoint_id(&ep.method, &ep.path),
                    ImpactNodeKind::Endpoint,
                    format!(
                        "{} {}",
                        ep.method.to_ascii_uppercase(),
                        normalize_path_pattern(&ep.path)
                    ),
                    Some(ep.file.clone()),
                    Some(ep.line),
                );
                for sid in &screen_ids {
                    let sidx = self.out.ensure_node(
                        &format!("screen:{sid}"),
                        ImpactNodeKind::Screen,
                        sid.clone(),
                        None,
                        None,
                    );
                    self.out.add_edge(
                        sidx,
                        ep_idx,
                        ImpactEdgeRelation::TriggersEndpoint,
                        EdgeProvenance::UiBinding,
                        ev.clone(),
                    );
                }
            }
        }
    }

    fn correlate_transitions(&mut self, flow: &UiFlow) {
        for tr in &flow.transitions {
            match &tr.target {
                Target::Screen(to_sid) => {
                    let to_idx = self.out.ensure_node(
                        &format!("screen:{to_sid}"),
                        ImpactNodeKind::Screen,
                        to_sid.clone(),
                        None,
                        None,
                    );
                    let ev = Some(ImpactEvidence {
                        file: tr.file.clone(),
                        line: Some(tr.line),
                        detail: tr.trigger.clone().unwrap_or_else(|| "navigation".into()),
                        project: None,
                    });
                    for from_sid in resolve_origin_screens(flow, &tr.from) {
                        let from_idx = self.out.ensure_node(
                            &format!("screen:{from_sid}"),
                            ImpactNodeKind::Screen,
                            from_sid,
                            None,
                            None,
                        );
                        self.out.add_edge(
                            from_idx,
                            to_idx,
                            ImpactEdgeRelation::NavigatesTo,
                            EdgeProvenance::UiBinding,
                            ev.clone(),
                        );
                    }
                }
                Target::Unresolved(raw) => {
                    self.out.add_gap(ImpactGap {
                        kind: ImpactGapKind::PartialExtractor,
                        node_id: None,
                        layer: Some(ImpactLayer::Ui),
                        file: Some(tr.file.clone()),
                        line: Some(tr.line),
                        message: format!("Unresolved UI navigation target `{raw}`."),
                        project: None,
                    });
                }
            }
        }
    }

    fn correlate_access_policies(&mut self, flow: &UiFlow) {
        let chain_rows = access_chain(flow, ChainFrom::Endpoint, false, true);
        for (ep, row) in flow.endpoints.iter().zip(chain_rows.iter()) {
            let ep_key = format!(
                "{} {}",
                ep.method.to_ascii_uppercase(),
                normalize_path_pattern(&ep.path)
            );
            let ep_idx = self.out.ensure_node(
                &canonical_endpoint_id(&ep.method, &ep.path),
                ImpactNodeKind::Endpoint,
                ep_key.clone(),
                Some(ep.file.clone()),
                Some(ep.line),
            );
            let effective = state_text(&row.effective);
            let policy_idx = self.out.ensure_node(
                &format!("role_policy:{ep_key}"),
                ImpactNodeKind::RolePolicy,
                format!("{ep_key} [{effective}]"),
                Some(ep.file.clone()),
                Some(ep.line),
            );
            self.out
                .set_metadata(policy_idx, "endpoint_access", state_text(&ep.access));
            self.out
                .set_metadata(policy_idx, "effective_access", effective);
            self.out
                .set_metadata(policy_idx, "enforced_at", enforced_at(flow, ep).to_string());
            self.out.add_edge(
                policy_idx,
                ep_idx,
                ImpactEdgeRelation::RequiresAccess,
                EdgeProvenance::AccessPolicy,
                Some(ImpactEvidence {
                    file: ep.file.clone(),
                    line: Some(ep.line),
                    detail: format!("access {}", state_text(&row.effective)),
                    project: None,
                }),
            );
            for sl in flow.service_layers_of(ep) {
                if !sl.file.is_empty() {
                    let fidx = self.out.ensure_node(
                        &file_id(&sl.file),
                        ImpactNodeKind::File,
                        sl.file.clone(),
                        Some(sl.file.clone()),
                        None,
                    );
                    self.out.add_edge(
                        policy_idx,
                        fidx,
                        ImpactEdgeRelation::RequiresAccess,
                        EdgeProvenance::AccessPolicy,
                        Some(ImpactEvidence {
                            file: sl.file.clone(),
                            line: Some(sl.line),
                            detail: layer_text(sl),
                            project: None,
                        }),
                    );
                }
            }
        }
    }

    fn collect_ui_gaps(&mut self, flow: &UiFlow) {
        if !flow.complete {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::PartialExtractor,
                node_id: None,
                layer: Some(ImpactLayer::Ui),
                file: flow.diagnostics.first().map(|d| d.file.clone()),
                line: flow.diagnostics.first().map(|d| d.line),
                message: "UI flow extraction was incomplete; some screens, actions or roles may be missing.".into(),
                project: None,
            });
        }
        for ep in &flow.endpoints {
            if ep.file.starts_with("../") || ep.file.contains("::/") {
                self.out.add_gap(ImpactGap {
                    kind: ImpactGapKind::ExternalRepo,
                    node_id: Some(canonical_endpoint_id(&ep.method, &ep.path)),
                    layer: Some(ImpactLayer::Ui),
                    file: Some(ep.file.clone()),
                    line: Some(ep.line),
                    message: format!(
                        "Endpoint `{}` originates from an external `[views] backends` repo.",
                        ep.path
                    ),
                    project: None,
                });
            }
        }
    }
}

struct TestCorrelator<'a> {
    out: &'a mut ImpactGraph,
}

impl TestCorrelator<'_> {
    fn correlate(&mut self, graph: Option<&Graph>, tests: Option<&TestEvidenceReport>) {
        let Some(report) = tests else {
            self.emit_unmapped("No JUnit test evidence imported; 0 linked tests is not proof it is safe to skip tests.");
            return;
        };
        if report.status == "not_imported" || report.tests.is_empty() {
            self.emit_unmapped(
                "JUnit test evidence is not imported or contains no individual testcases.",
            );
            return;
        }
        let Some(graph) = graph else {
            self.emit_unmapped(
                "Source graph unavailable; cannot map tests to affected source files.",
            );
            return;
        };
        let file_targets: Vec<String> = self
            .out
            .nodes
            .iter()
            .filter(|n| n.kind == ImpactNodeKind::File)
            .filter_map(|n| n.file.clone())
            .collect();
        let mut saw_unmapped = report.status == "partial";
        let mut saw_stale = report.status == "stale";
        for chunk in file_targets.chunks(256) {
            let impact = test_impact(graph, report, chunk);
            saw_unmapped |= impact.unmapped_tests > 0;
            saw_stale |= impact.stale_tests > 0;
            for hit in impact.selected {
                self.record_test_hit(&hit);
            }
        }
        if saw_unmapped {
            self.emit_unmapped(
                "Some testcases lack explicit source mappings; 0 linked tests never proves safety.",
            );
        }
        if saw_stale {
            self.out.add_gap(ImpactGap {
                kind: ImpactGapKind::StaleEvidence,
                node_id: None,
                layer: Some(ImpactLayer::Test),
                file: report.report_path.clone(),
                line: None,
                message: "Imported JUnit test mappings are stale relative to current source files."
                    .into(),
                project: None,
            });
        }
    }

    fn record_test_hit(&mut self, hit: &crate::test_evidence::TestImpactMatch) {
        let tid = self.out.ensure_node(
            &format!("test:{}", hit.test_id),
            ImpactNodeKind::Test,
            hit.name.clone(),
            None,
            None,
        );
        self.out.set_metadata(tid, "outcome", hit.outcome.clone());
        self.out.set_metadata(tid, "reason", hit.reason.clone());
        self.out.set_metadata(tid, "suite", hit.suite.clone());
        if let Some(dur) = hit.duration_seconds {
            self.out
                .set_metadata(tid, "duration_seconds", format!("{dur:.3}"));
        }
        for src in &hit.matched_sources {
            let fidx = self.out.ensure_node(
                &file_id(src),
                ImpactNodeKind::File,
                src.clone(),
                Some(src.clone()),
                None,
            );
            self.out.add_edge(
                tid,
                fidx,
                ImpactEdgeRelation::CoversSource,
                EdgeProvenance::TestLink,
                Some(ImpactEvidence {
                    file: src.clone(),
                    line: None,
                    detail: format!("{} ({})", hit.reason, hit.outcome),
                    project: None,
                }),
            );
        }
    }

    fn emit_unmapped(&mut self, msg: &str) {
        self.out.add_gap(ImpactGap {
            kind: ImpactGapKind::UnmappedTests,
            node_id: None,
            layer: Some(ImpactLayer::Test),
            file: None,
            line: None,
            message: msg.into(),
            project: None,
        });
    }
}

fn resolve_origin_screens(flow: &UiFlow, origin: &Origin) -> Vec<String> {
    match origin {
        Origin::Screen(id) => vec![id.clone()],
        Origin::AnyScreen { application } => flow
            .screens
            .iter()
            .filter(|s| s.application.as_deref().unwrap_or("") == application.as_str())
            .map(|s| s.id.clone())
            .collect(),
    }
}
