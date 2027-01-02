//! The detail panel of a selection: the port of `renderWorldContext` and
//! the evidence part of `worldDetails`. Each line has a kind; the view
//! holds the translated template per kind (see `start_details.slint`).

use std::collections::BTreeMap;

use slint::{ModelRc, VecModel};

pub(super) use super::lines::{kind, line};
use super::state::{Lens, Selection, StartState};
use super::{class_detail, coverage_detail};
use crate::format::{Locale, known};
use crate::ui::{StartLine, StartModel};

fn opt(l: Locale, v: Option<f64>) -> String {
    known(v, |v| l.num(v, 2))
}

/// A count in the window's number format.
fn n(l: Locale, v: impl TryInto<i64>) -> String {
    l.int(v.try_into().unwrap_or(i64::MAX))
}

/// Fill the panel fields of the model for the current selection.
pub fn fill(m: &mut StartModel, s: &StartState, l: Locale) {
    let Some(sel) = &s.selection else { return };
    let Some(area) = s.scope.areas.get(sel.area) else {
        return;
    };
    m.has_selection = true;
    m.details_open = s.details_open;
    m.can_explore = sel.entity.is_none() && area.module;
    m.detail_title = sel
        .entity
        .map(|e| {
            let e = s.ev.entity(e);
            e.class_id.clone().unwrap_or_else(|| e.node.clone())
        })
        .unwrap_or_else(|| area.name.clone())
        .into();
    let mut lines = Vec::new();
    match s.lens {
        Lens::Explore => explore(l, &mut lines, s, sel),
        Lens::Coverage => coverage(l, &mut lines, s, sel),
        Lens::Problems => problems(l, &mut lines, s, sel),
    }
    if s.lens != Lens::Explore
        && let Some(e) = sel.entity
    {
        entity_metrics_section(l, &mut lines, s, e);
    }
    if sel.entity.is_none() {
        members(l, &mut lines, s, sel);
    }
    evidence(&mut lines, s, sel);
    source_dependencies(&mut lines, s);
    m.detail_lines = ModelRc::new(VecModel::from(lines));
    m.detail_class = sel
        .entity
        .is_some_and(|e| s.ev.entity(e).class_id.is_some());
    m.detail_cyclic = area.cyclic;
    let same_area = s.blame.area == area.name;
    m.blame_running = s.blame.running && same_area;
    if same_area {
        m.blame_summary = s.blame.summary.as_str().into();
        m.blame_edge = s.blame.edge.as_str().into();
        m.blame_notes = s.blame.notes.as_str().into();
    }
    m.detail_copy = s.copy_value().into();
    m.detail_ai = s.ai_context().into();
}

fn members_of<'a>(s: &'a StartState, sel: &'a Selection) -> Vec<usize> {
    match (sel.entity, &sel.members) {
        (Some(e), _) => vec![e],
        (None, Some(m)) => m.clone(),
        (None, None) => s.scope.areas[sel.area].entities.clone(),
    }
}

fn explore(l: Locale, out: &mut Vec<StartLine>, s: &StartState, sel: &Selection) {
    let Some(e) = sel.entity else {
        let values: Vec<f64> = members_of(s, sel)
            .into_iter()
            .filter_map(|e| s.value(e))
            .collect();
        let max = values.iter().copied().reduce(f64::max);
        out.push(line(
            kind::ENTRIES_MEASURED,
            n(l, values.len()),
            n(l, members_of(s, sel).len()),
            opt(l, max),
        ));
        out.push(line(kind::PICK_CLASS, "", "", ""));
        return;
    };
    let ent = s.ev.entity(e);
    out.push(match &ent.class_id {
        Some(id) => line(kind::CLASS, id.as_str(), "", ""),
        None => line(kind::FILE_ONLY, "", "", ""),
    });
    if s.kpi_active() {
        out.push(line(kind::KPI_VALUE, opt(l, s.value(e)), "", ""));
        match &ent.class_id {
            Some(id) => class_detail::kpi(l, out, s, id),
            None => out.push(line(kind::NO_KPI, "", "", "")),
        }
        out.push(line(
            kind::MAX_CC,
            opt(l, ent.max_complexity.map(f64::from)),
            "",
            "",
        ));
    } else {
        out.push(line(
            kind::MAX_CC,
            opt(l, ent.max_complexity.map(f64::from)),
            "",
            "",
        ));
        out.push(line(
            kind::MEASURED_METHODS,
            n(l, ent.measured_methods),
            n(l, ent.declared_methods),
            "",
        ));
    }
    class_detail::methods(l, out, s, e);
    if let Some(id) = &ent.class_id {
        class_detail::others(l, out, s, id);
    }
}

/// Full class & method metrics for any opened entity outside the Explore lens
/// (`Problems` and `Coverage`), so clicking a class always shows all its metrics.
fn entity_metrics_section(l: Locale, out: &mut Vec<StartLine>, s: &StartState, e: usize) {
    let ent = s.ev.entity(e);
    out.push(match &ent.class_id {
        Some(id) => line(kind::CLASS, id.as_str(), "", ""),
        None => line(kind::FILE_ONLY, "", "", ""),
    });
    out.push(line(
        kind::MAX_CC,
        opt(l, ent.max_complexity.map(f64::from)),
        "",
        "",
    ));
    out.push(line(
        kind::MEASURED_METHODS,
        n(l, ent.measured_methods),
        n(l, ent.declared_methods),
        "",
    ));
    if let Some(id) = &ent.class_id {
        class_detail::others(l, out, s, id);
    }
    class_detail::methods(l, out, s, e);
}

fn coverage(l: Locale, out: &mut Vec<StartLine>, s: &StartState, sel: &Selection) {
    let files: BTreeMap<&str, usize> = members_of(s, sel)
        .into_iter()
        .map(|e| (s.ev.entity(e).node.as_str(), e))
        .collect();
    let measured: Vec<_> = files
        .values()
        .filter_map(|&e| s.ev.entity(e).coverage.as_ref()?.lines.clone())
        .collect();
    if measured.is_empty() {
        out.push(line(kind::COVERAGE_UNKNOWN, "", "", ""));
    } else {
        let covered: u64 = measured.iter().map(|l| l.covered).sum();
        let total: u64 = measured.iter().map(|l| l.total).sum();
        out.push(line(
            kind::FILE_COVERAGE,
            n(l, covered),
            n(l, total),
            n(l, total.saturating_sub(covered)),
        ));
    }
    out.push(line(
        kind::FILES_MEASURED,
        n(l, measured.len()),
        n(l, files.len()),
        "",
    ));
    if let Some(e) = sel.entity {
        coverage_detail::lines(out, &s.files, &s.ev.entity(e).node, l);
        let open = s.sections.get(coverage_detail::REVIEW).copied() == Some(true);
        coverage_detail::review(out, &s.files, open.then_some(s.limit), l);
    }
}

fn problems(l: Locale, out: &mut Vec<StartLine>, s: &StartState, sel: &Selection) {
    let area = &s.scope.areas[sel.area];
    out.push(line(
        if area.cyclic {
            kind::IN_CYCLE
        } else {
            kind::NO_CYCLE
        },
        "",
        "",
        "",
    ));
    out.push(line(kind::FINDINGS, n(l, area.findings.len()), "", ""));
    for &f in area.findings.iter().take(s.limit) {
        out.push(line(kind::TEXT, finding_text(s, f), "", ""));
    }
}

fn finding_text(s: &StartState, f: usize) -> String {
    let f = &s.ev.findings[f];
    f.message.clone().unwrap_or_else(|| format!("{:?}", f.kind))
}

/// The member list of an area or a grouped surface.
fn members(l: Locale, out: &mut Vec<StartLine>, s: &StartState, sel: &Selection) {
    let label = |e: usize| {
        let e = s.ev.entity(e);
        e.class_id.clone().unwrap_or_else(|| e.node.clone())
    };
    let mut rows = members_of(s, sel);
    if s.lens == Lens::Explore {
        rows.sort_by(|&a, &b| {
            let v = |e: usize| s.value(e).unwrap_or(-1.0);
            v(b).total_cmp(&v(a)).then_with(|| label(a).cmp(&label(b)))
        });
    } else {
        rows.sort_by_key(|&e| label(e));
    }
    for &e in rows.iter().take(s.limit) {
        let value = if s.lens == Lens::Explore {
            opt(l, s.value(e))
        } else {
            String::new()
        };
        out.push(StartLine {
            entity: e as i32,
            ..line(kind::MEMBER, label(e), value, "")
        });
    }
    if rows.len() > s.limit {
        out.push(line(kind::MORE, n(l, rows.len() - s.limit), "", ""));
    }
}

/// The source dependencies of the selection ([`super::source_deps`]).
fn source_dependencies(out: &mut Vec<StartLine>, s: &StartState) {
    let Some(t) = s.action_target() else { return };
    let Some(deps) = super::source_deps::of(&s.ev.graph, &t.node) else {
        return;
    };
    let (ins, outs) = (deps.incoming.len(), deps.outgoing.len());
    out.push(StartLine {
        flag: t.class_id.is_some(),
        ..line(
            kind::SRC_HEAD,
            deps.name.as_str(),
            ins.to_string(),
            outs.to_string(),
        )
    });
    for (dir, rows) in [(0, &deps.incoming), (1, &deps.outgoing)] {
        out.push(StartLine {
            entity: dir,
            ..line(kind::SRC_DIR, rows.len().to_string(), "", "")
        });
        for n in rows.iter().take(s.limit) {
            let weight = n.weight.to_string();
            out.push(line(kind::SRC_NODE, n.node.as_str(), weight, ""));
            out.extend(n.refs.iter().map(|r| line(kind::PATH, r.as_str(), "", "")));
        }
        if rows.is_empty() {
            out.push(line(kind::SRC_NONE, "", "", ""));
        }
        if rows.len() > s.limit {
            out.push(line(kind::MORE, (rows.len() - s.limit).to_string(), "", ""));
        }
    }
}

/// The entry of connection `i` of the scope; open, its dependency count
/// and the way to the neighbour of `area`.
fn connection(out: &mut Vec<StartLine>, s: &StartState, area: usize, i: usize) {
    let c = &s.scope.connections[i];
    let areas = &s.scope.areas;
    let open = s.connection_open(i);
    out.push(StartLine {
        id: i as i32,
        open,
        ..line(
            kind::CONNECTION,
            areas[c.from].name.as_str(),
            areas[c.to].name.as_str(),
            if c.cyclic { "1" } else { "" },
        )
    });
    if open {
        let count = c.references.map_or(String::new(), |n| n.to_string());
        out.push(line(kind::REFERENCES, count, "", ""));
        let other = if c.from == area { c.to } else { c.from };
        out.push(StartLine {
            entity: other as i32,
            ..line(kind::NEIGHBOR, "", "", "")
        });
    }
}

/// Connections of the area at this level and its findings with evidence.
fn evidence(out: &mut Vec<StartLine>, s: &StartState, sel: &Selection) {
    out.push(line(kind::EVIDENCE, "", "", ""));
    let areas = &s.scope.areas;
    let edges: Vec<_> = (0..s.scope.connections.len())
        .filter(|&i| {
            let c = &s.scope.connections[i];
            c.from == sel.area || c.to == sel.area
        })
        .collect();
    for &i in edges.iter().take(s.limit) {
        connection(out, s, sel.area, i);
    }
    let findings = &areas[sel.area].findings;
    for &f in findings.iter().take(s.limit) {
        out.push(line(kind::TEXT, finding_text(s, f), "", ""));
        for r in s.ev.findings[f].evidence.iter().take(5) {
            out.push(line(
                kind::MUTED,
                format!("{}:{} {}", r.file, r.line, r.raw),
                "",
                "",
            ));
        }
    }
    if edges.is_empty() && findings.is_empty() {
        out.push(line(kind::NO_EVIDENCE, "", "", ""));
    }
    if edges.len() > s.limit || findings.len() > s.limit {
        out.push(line(kind::MORE, "", "", ""));
    }
}

#[cfg(test)]
mod metrics_tests {
    use super::*;
    use crate::start_ui::evidence::Evidence;
    use crate::start_ui::state::from_evidence;
    use slint::Model;

    #[test]
    fn opened_class_shows_all_metrics_in_problems_and_coverage_lenses() {
        let copy = crate::config_editor::tests::fixture("java-packages");
        let loaded = svelo_engine::load_config(None, copy.path()).expect("config");
        let run =
            svelo_engine::analyze_run_quiet(copy.path(), &loaded, svelo_engine::Level::Module)
                .expect("analyze");
        let calls = svelo_engine::analyze_calls(copy.path(), &run.config);
        let coverage = svelo_engine::read_test_coverage(copy.path(), &run.config, &run.graph);
        let world = svelo_engine::architecture_world(&run.graph, &calls, &coverage);
        let mut s = from_evidence(
            Evidence::new(run.graph, run.report.findings, &calls, world),
            None,
        );
        let e = (0..s.ev.world.entities.len())
            .find(|&i| {
                s.ev.entity(i)
                    .class_id
                    .as_ref()
                    .is_some_and(|id| s.ev.classes.contains_key(id))
            })
            .expect("measured class");
        let area = s
            .scope
            .areas
            .iter()
            .position(|a| a.entities.contains(&e))
            .expect("area");
        s.select(Selection {
            area,
            entity: Some(e),
            members: None,
        });
        for lens in [Lens::Problems, Lens::Coverage] {
            s.set_lens(lens);
            let mut m = StartModel::default();
            fill(&mut m, &s, Locale::En);
            let kinds: Vec<i32> = m.detail_lines.iter().map(|r| r.kind).collect();
            for req in [
                kind::MAX_CC,
                kind::OTHER_METRICS,
                kind::KPI_ROW,
                kind::METHODS,
            ] {
                assert!(
                    kinds.contains(&req),
                    "lens {lens:?} missing detail line kind {req}: {kinds:?}"
                );
            }
        }
    }
}
