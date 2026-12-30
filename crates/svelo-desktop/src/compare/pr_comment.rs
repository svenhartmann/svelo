//! PR-comment Markdown rendering for a Compare run (`from → to`, branch or
//! staged index) from its already-computed [`ArchitectureDiffDetails`].
//! Runs on the compare worker thread without a second Git checkout.

use std::collections::BTreeSet;
use std::path::Path;

use svelo_engine::analysis::{analyze_review, find_sccs};
use svelo_engine::core::{
    ArchitectureDiffDetails, Cut, Finding, FindingKind, Graph, ReviewSources, aggregate,
};
use svelo_engine::report::{EdgeDelta, append_delta_diagram, render_pr_comment};

/// Render the Markdown PR comment for `details` using the optional decision
/// register under `root` (missing or corrupt registers degrade cleanly to an
/// empty register) plus a 1-hop Mermaid delta diagram when module edges changed.
pub fn render(details: &ArchitectureDiffDetails, root: &Path) -> String {
    let depth = details.module_depth as usize;
    let base_view = aggregate(
        &details.base_graph,
        &Cut::at_depth(&details.base_graph, depth),
    );
    let target_view = aggregate(
        &details.target_graph,
        &Cut::at_depth(&details.target_graph, depth),
    );
    let sources = ReviewSources::default();
    let (Ok(base), Ok(target)) = (
        analyze_review(&details.base_graph, &base_view, &sources, &[]),
        analyze_review(&details.target_graph, &target_view, &sources, &[]),
    ) else {
        return String::new();
    };
    let register = svelo_engine::load_register(root).unwrap_or_default();
    let mut markdown = render_pr_comment(&base, &target, &register);
    let delta = edge_delta(&base_view, &target_view, &details.new_findings);
    append_delta_diagram(&mut markdown, &delta);
    markdown
}

/// Write the PR-comment Markdown to `path`, returning the saved file name.
pub fn write_markdown(path: &Path, markdown: &str) -> Result<String, String> {
    crate::export::write(path, markdown.as_bytes()).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "svelo-pr-comment.md".into());
    Ok(name)
}

fn edge_delta(base_view: &Graph, target_view: &Graph, new_findings: &[Finding]) -> EdgeDelta {
    let base_edges = named_edges(base_view);
    let target_edges = named_edges(target_view);
    let violating_set = violating_edges(target_view, new_findings);
    let mut added = Vec::new();
    let mut violating = Vec::new();
    for edge in target_edges.difference(&base_edges) {
        if violating_set.contains(edge) {
            violating.push(edge.clone());
        } else {
            added.push(edge.clone());
        }
    }
    let removed = base_edges.difference(&target_edges).cloned().collect();
    EdgeDelta {
        added,
        removed,
        violating,
    }
}

fn named_edges(view: &Graph) -> BTreeSet<(String, String)> {
    view.edges
        .iter()
        .filter_map(|edge| {
            let from = view.node_name(edge.from)?;
            let to = view.node_name(edge.to)?;
            (from != to).then(|| (from.to_string(), to.to_string()))
        })
        .collect()
}

fn violating_edges(view: &Graph, new_findings: &[Finding]) -> BTreeSet<(String, String)> {
    let mut violating = BTreeSet::new();
    for scc in find_sccs(view) {
        for (from, to) in scc.edges {
            if let (Some(f), Some(t)) = (view.node_name(from), view.node_name(to)) {
                violating.insert((f.to_string(), t.to_string()));
            }
        }
    }
    for finding in new_findings {
        if finding.kind != FindingKind::LayerViolation {
            continue;
        }
        for pair in finding.nodes.as_chunks::<2>().0 {
            violating.insert((pair[0].clone(), pair[1].clone()));
        }
    }
    violating
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use svelo_engine::core::{ArchitectureDiffDetails, Graph, GraphBuilder, Ref, Status, Summary};

    use crate::compare::diff::Comparison;

    fn graph(files: &[&str], edges: &[(&str, &str)]) -> Graph {
        let mut builder = GraphBuilder::new();
        let mut ids = BTreeMap::new();
        for &file in files {
            ids.insert(file, builder.ensure_path(file, Some("ts")));
        }
        for &(from, to) in edges {
            let r = Ref {
                file: from.into(),
                line: 1,
                raw: format!("import '{to}';"),
            };
            builder.edge(ids[from], ids[to], r).expect("valid edge");
        }
        builder.build("/repo".into())
    }

    fn diff_details(base: Graph, target: Graph) -> ArchitectureDiffDetails {
        let zero = Summary {
            nodes: 0,
            edges: 0,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 0,
            acd: 0.0,
            nccd: 0.0,
        };
        ArchitectureDiffDetails {
            module_depth: 0,
            base_graph: base,
            target_graph: target,
            base_summary: zero.clone(),
            target_summary: zero,
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
            added_edges: Vec::new(),
            removed_edges: Vec::new(),
            changed_edges: Vec::new(),
            new_findings: Vec::new(),
            resolved_findings: Vec::new(),
        }
    }

    fn tr_texts(slint: &str) -> Vec<String> {
        let mut out = Vec::new();
        for rest in slint.split("@tr(\"").skip(1) {
            let mut text = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => text.extend(chars.next()),
                    c => text.push(c),
                }
            }
            if !text.is_empty() && !chars.as_str().trim_start().starts_with("=>") {
                out.push(text);
            }
        }
        out
    }

    // SPEC: R7
    #[test]
    fn branch_diff_with_added_cycle_renders_deltas_findings_and_mermaid() {
        let root = tempfile::tempdir().expect("tempdir");
        let base = graph(
            &["core/a.ts", "ui/v.ts", "util/u.ts"],
            &[("ui/v.ts", "core/a.ts")],
        );
        let target = graph(
            &["core/a.ts", "ui/v.ts", "util/u.ts", "extra/e.ts"],
            &[
                ("ui/v.ts", "core/a.ts"),
                ("core/a.ts", "ui/v.ts"),
                ("extra/e.ts", "core/a.ts"),
            ],
        );
        let md = super::render(&diff_details(base, target), root.path());
        for needle in [
            "## Architektur-Review",
            "### Zusammenfassung",
            "Priorisierte Befunde: 0 → 1 (+1)",
            "Zyklische Knoten: 0 → 2 (+2)",
            "Größte SCC: 0 → 2 (+2)",
            "ACD:",
            "NCCD:",
            "### Neue Befunde seit base",
            "`core`",
            "`ui`",
            "### Abhängigkeits-Delta",
            "```mermaid\nflowchart LR\n",
            "\"core\"",
            "\"ui\"",
            "\"extra\"",
            "-->",
        ] {
            assert!(md.contains(needle), "missing {needle:?} in:\n{md}");
        }
        assert!(!md.contains("Keine neuen Befunde gegenüber base."), "{md}");
    }

    // SPEC: R7
    #[test]
    fn staged_diff_renders_resolved_findings_and_omits_empty_mermaid() {
        let root = tempfile::tempdir().expect("tempdir");
        let cyclic = graph(
            &["core/a.ts", "ui/v.ts", "extra/e.ts"],
            &[
                ("ui/v.ts", "core/a.ts"),
                ("core/a.ts", "ui/v.ts"),
                ("extra/e.ts", "core/a.ts"),
            ],
        );
        let fixed = graph(
            &["core/a.ts", "ui/v.ts", "extra/e.ts"],
            &[("ui/v.ts", "core/a.ts"), ("extra/e.ts", "core/a.ts")],
        );
        let resolved = diff_details(cyclic, fixed.clone());
        assert_eq!(Comparison::build(&resolved, "feature", "").to, "");

        let md_fixed = super::render(&resolved, root.path());
        for needle in [
            "### Behoben seit base",
            "`core`",
            "`ui`",
            "Keine neuen Befunde gegenüber base.",
            "Zyklische Knoten: 2 → 0 (-2)",
            "Priorisierte Befunde: 1 → 0 (-1)",
        ] {
            assert!(md_fixed.contains(needle), "missing {needle:?}:\n{md_fixed}");
        }
        assert!(
            !md_fixed.contains("Keine Befunde gegenüber base verschwunden."),
            "{md_fixed}"
        );

        let same_edges = graph(
            &["core/a.ts", "ui/v.ts", "extra/e.ts", "util/u.ts"],
            &[("ui/v.ts", "core/a.ts"), ("extra/e.ts", "core/a.ts")],
        );
        let md_clean = super::render(&diff_details(fixed, same_edges), root.path());
        for needle in [
            "## Architektur-Review",
            "Keine neuen Befunde gegenüber base.",
            "Keine Befunde gegenüber base verschwunden.",
        ] {
            assert!(md_clean.contains(needle), "missing {needle:?}:\n{md_clean}");
        }
        assert!(
            !md_clean.contains("```mermaid") && !md_clean.contains("### Abhängigkeits-Delta"),
            "no edge delta must not emit an empty Mermaid block:\n{md_clean}"
        );
    }

    // SPEC: R7
    #[test]
    fn register_missing_legacy_and_corrupt_render_cleanly() {
        let base = graph(&["core/a.ts", "ui/v.ts"], &[("ui/v.ts", "core/a.ts")]);
        let details = diff_details(base.clone(), base);

        let missing = tempfile::tempdir().expect("tempdir");
        assert!(
            svelo_engine::load_register(missing.path())
                .expect("missing register is empty")
                .decisions
                .is_empty()
        );
        let md_missing = super::render(&details, missing.path());
        assert!(
            md_missing.contains("### Akzeptierte Risiken"),
            "{md_missing}"
        );
        assert!(
            md_missing.contains("Keine akzeptierten Risiken registriert."),
            "{md_missing}"
        );

        let with_legacy = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(with_legacy.path().join(".svelo")).expect("mkdir .svelo");
        let legacy_json = concat!(
            r#"{"schema_version":1,"review_revision":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","decision_revision":null,"decisions":["#,
            r#"{"finding_id":"cycle:core-ui","finding_fingerprint":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","status":"accepted_risk","owner":"@arch","reason":"Temporary migration boundary","expires_on":"2099-12-31","links":["docs/adr/001.md"]},"#,
            r#"{"finding_id":"cycle:planned-only","finding_fingerprint":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","status":"planned","owner":"@arch","reason":"Scheduled refactor","expires_on":null}"#,
            r#"]}"#
        );
        fs::write(
            with_legacy.path().join(".svelo/review-decisions.json"),
            legacy_json,
        )
        .expect("write register");
        let parsed = svelo_engine::load_register(with_legacy.path()).expect("fixture parses");
        assert_eq!(parsed.decisions.len(), 2);

        let md_reg = super::render(&details, with_legacy.path());
        for needle in [
            "### Akzeptierte Risiken",
            "`cycle:core-ui`",
            "Temporary migration boundary",
        ] {
            assert!(md_reg.contains(needle), "missing {needle:?}:\n{md_reg}");
        }
        assert!(
            !md_reg.contains("Keine akzeptierten Risiken registriert."),
            "{md_reg}"
        );
        assert!(!md_reg.contains("cycle:planned-only"), "{md_reg}");

        let corrupt = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(corrupt.path().join(".svelo")).expect("mkdir .svelo");
        fs::write(corrupt.path().join(".svelo/reviews.json"), "{broken json").expect("write");
        let md_corrupt = super::render(&details, corrupt.path());
        assert!(
            md_corrupt.contains("Keine akzeptierten Risiken registriert."),
            "{md_corrupt}"
        );
    }

    // SPEC: R7
    #[test]
    fn comparison_exposes_pr_comment_and_wires_git_and_ui() {
        let root = tempfile::tempdir().expect("tempdir");
        assert!(Comparison::default().pr_comment.is_empty());

        let base = graph(&["core/a.ts", "ui/v.ts"], &[("ui/v.ts", "core/a.ts")]);
        let target = graph(
            &["core/a.ts", "ui/v.ts", "extra/e.ts"],
            &[
                ("ui/v.ts", "core/a.ts"),
                ("core/a.ts", "ui/v.ts"),
                ("extra/e.ts", "core/a.ts"),
            ],
        );
        let details = diff_details(base, target);
        let mut cmp = Comparison::build(&details, "main", "feature");
        let rendered = super::render(&details, root.path());
        cmp.pr_comment = rendered.clone();
        assert_eq!(cmp.pr_comment, rendered);
        assert!(cmp.pr_comment.contains("## Architektur-Review"));
        assert!(cmp.pr_comment.contains("```mermaid"));

        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let git_rs = fs::read_to_string(crate_dir.join("src/compare/git.rs")).expect("git.rs");
        assert!(git_rs.contains("pr_comment") && git_rs.contains("render"));
        let ui_rs = fs::read_to_string(crate_dir.join("src/compare_ui.rs")).expect("compare_ui.rs");
        assert!(ui_rs.contains("set_pr_comment") && ui_rs.contains("on_export_pr_comment"));
    }

    // SPEC: R7
    #[test]
    fn slint_pr_comment_controls_and_german_translations() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ui_dir = crate_dir.join("../svelo-desktop-ui");
        let slint = fs::read_to_string(ui_dir.join("ui/compare_view.slint")).expect("slint");
        let compare_po = fs::read_to_string(ui_dir.join("lang/de/compare.po")).expect("compare.po");

        for token in [
            "pr-comment",
            "export-pr-comment()",
            "Copy PR comment",
            "Export PR comment…",
        ] {
            assert!(
                slint.contains(token),
                "missing `{token}` in compare_view.slint"
            );
        }

        let texts = tr_texts(&slint);
        for label in [
            "Copy PR comment",
            "Export PR comment…",
            "PR comment copied.",
        ] {
            assert!(texts.iter().any(|t| t == label), "missing @tr({label:?})");
            assert!(
                compare_po.contains(&format!("msgid \"{label}\"")),
                "missing msgid {label:?} in lang/de/compare.po"
            );
        }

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
}
