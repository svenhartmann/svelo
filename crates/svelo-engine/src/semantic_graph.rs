//! Project compiler-resolved dependencies onto the existing file graph.

use std::collections::{BTreeMap, BTreeSet};

use svelo_core::{CallAnalysis, CallClass, Config, Edge, Graph, NodeId, NodeKind, Ref, SveloError};
use svelo_extract::{SourceFile, strip_root};

use crate::pipeline::SourceNames;

/// Enrich the import graph before any SCC, gate or metric is calculated.
/// Only compiler-resolved source relationships are projected; unsupported
/// languages and missing references remain explicit coverage limitations.
pub(crate) fn integrate_graph(
    root: &std::path::Path,
    files: &[SourceFile],
    config: &Config,
    graph: &mut Graph,
) -> Result<(), SveloError> {
    integrate_graph_named(root, files, config, graph, None)
}

/// [`integrate_graph`] reusing the build's node names instead of extracting again.
pub(crate) fn integrate_graph_named(
    root: &std::path::Path,
    files: &[SourceFile],
    config: &Config,
    graph: &mut Graph,
    names: Option<&SourceNames>,
) -> Result<(), SveloError> {
    let calls = svelo_semantic::analyze_calls_with_files(root, files, config);
    let crates = crate::semantic_crates::CrateDependencies::read(root, files, config);
    let declared = crate::semantic_crates::declared_only(&calls, &crates);
    let projected = declared.as_ref().map_or(&calls, |(kept, _)| kept);
    let projection = apply_semantic_dependencies(files, config, graph, projected, names)?;
    let mut diagnostics = calls.diagnostics;
    if let Some((_, left_out)) = declared {
        diagnostics.push(format!(
            "{left_out} Rust calls, type uses and supertypes reach a workspace crate the caller's manifest does not declare (through a re-export); their import edge stands for them."
        ));
    }
    if projection.skipped_project_calls > 0
        || projection.skipped_supertypes > 0
        || projection.skipped_type_uses > 0
    {
        diagnostics.push(format!(
            "{} project calls and {} supertype relationships could not be mapped to unique source files; no dependency was invented.",
            projection.skipped_project_calls, projection.skipped_supertypes
        ));
    }
    if projection.skipped_type_uses > 0 {
        diagnostics.push(format!(
            "{} resolved type uses have ambiguous source-file mappings and were not projected.",
            projection.skipped_type_uses
        ));
    }
    let status = if calls.status == "ready"
        && (projection.skipped_project_calls > 0
            || projection.skipped_supertypes > 0
            || projection.skipped_type_uses > 0)
    {
        "partial".to_string()
    } else {
        calls.status
    };
    graph.semantic = Some(svelo_core::SemanticDependencyCoverage {
        status,
        analyzers: calls.analyzers,
        projected_calls: projection.projected_calls,
        projected_supertypes: projection.projected_supertypes,
        projected_type_uses: projection.projected_type_uses,
        skipped_type_uses: projection.skipped_type_uses,
        skipped_project_calls: projection.skipped_project_calls,
        diagnostics,
    });
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectionSummary {
    pub projected_calls: usize,
    pub projected_supertypes: usize,
    pub projected_type_uses: usize,
    pub skipped_type_uses: usize,
    pub skipped_project_calls: usize,
    pub skipped_supertypes: usize,
    pub added_edges: usize,
}

#[tracing::instrument(skip_all)]
pub(crate) fn apply_semantic_dependencies(
    files: &[SourceFile],
    config: &Config,
    graph: &mut Graph,
    calls: &CallAnalysis,
    names: Option<&SourceNames>,
) -> Result<ProjectionSummary, SveloError> {
    let mut summary = ProjectionSummary::default();
    if calls.classes.is_empty() && calls.calls.is_empty() {
        return Ok(summary);
    }
    let sources = source_nodes(files, config, graph, names)?;
    let names: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .map(|node| (node.id, node.name.as_str()))
        .collect();
    // A duplicated compiler identity is ambiguous even when its first record
    // happens to match a graph node. Never choose an arbitrary declaration.
    let mut classes = BTreeMap::new();
    for class in &calls.classes {
        classes
            .entry(class.id.as_str())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(class));
    }
    let mut methods = BTreeMap::new();
    for method in &calls.methods {
        methods
            .entry(method.id.as_str())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(method));
    }
    let class_node = |class: &CallClass| {
        sources
            .get(class.file.as_str())
            .copied()
            .filter(|id| names.get(id).copied() == Some(class.graph_node.as_str()))
    };
    let unique_class_target = |class: &CallClass| match class.declaration_files.as_deref() {
        Some([file]) if file == &class.file => class_node(class),
        Some(_) => None,
        None if class.language.as_deref() == Some("csharp") => None,
        None => class_node(class),
    };
    // Keep source locations canonical and deduplicated independently of compiler
    // traversal order. The column disambiguates repeated expressions on one line.
    let mut evidence = BTreeMap::<_, BTreeSet<_>>::new();
    for call in calls
        .calls
        .iter()
        .filter(|call| call.resolution == "project")
    {
        let endpoints = (|| {
            let owner = classes.get(call.from_class.as_str()).copied().flatten()?;
            class_node(owner)?;
            let target = classes.get(call.to_class.as_deref()?).copied().flatten()?;
            class_node(target)?;
            let from = sources.get(call.file.as_str()).copied()?;
            // C# partial types can declare the called method in a different file
            // from the first class declaration. Implicit constructors have no
            // method record and fall back to the verified class declaration.
            let to = match call.to_method.as_deref().and_then(|id| methods.get(id)) {
                Some(Some(method)) if method.class_id == target.id => {
                    sources.get(method.file.as_str()).copied()?
                }
                Some(_) => return None,
                None => unique_class_target(target)?,
            };
            Some((from, to))
        })();
        let Some((from, to)) = endpoints else {
            summary.skipped_project_calls += 1;
            continue;
        };
        if from != to
            && evidence.entry((from, to)).or_default().insert((
                call.file.clone(),
                call.line,
                format!("[semantic call] column {}: {}", call.column, call.code),
            ))
        {
            summary.projected_calls += 1;
        }
    }
    for class in &calls.classes {
        for parent in &class.supertypes {
            // Unknown identities are external supertypes, not local edges.
            let Some(parent_entry) = classes.get(parent.as_str()) else {
                continue;
            };
            let to = parent_entry.and_then(unique_class_target);
            let unique_source = classes
                .get(class.id.as_str())
                .copied()
                .flatten()
                .and_then(class_node)
                .is_some();
            let sites: Vec<_> = if let Some(sites) = &class.supertype_sites {
                sites
                    .iter()
                    .filter(|site| &site.target == parent)
                    .map(|site| (site.file.as_str(), site.line))
                    .collect()
            } else if class.language.as_deref() != Some("csharp") {
                // Java has one source declaration per type. A legacy C# type
                // can be partial and provides no evidence for its base clause.
                vec![(class.file.as_str(), class.line)]
            } else {
                vec![]
            };
            let Some(to) = to.filter(|_| unique_source && !sites.is_empty()) else {
                summary.skipped_supertypes += 1;
                continue;
            };
            for (file, line) in sites {
                let Some(&from) = sources.get(file) else {
                    summary.skipped_supertypes += 1;
                    continue;
                };
                if from != to
                    && evidence.entry((from, to)).or_default().insert((
                        file.to_string(),
                        line,
                        format!("[semantic supertype] {} -> {}", class.name, parent),
                    ))
                {
                    summary.projected_supertypes += 1;
                }
            }
        }
    }
    if let Some(details) = &calls.details {
        for used in details
            .type_uses
            .iter()
            .filter(|u| u.resolution == "project")
        {
            let endpoints = (|| {
                let owner = classes.get(used.from_class.as_str()).copied().flatten()?;
                class_node(owner)?;
                let target = classes.get(used.to_class.as_deref()?).copied().flatten()?;
                Some((
                    sources.get(used.file.as_str()).copied()?,
                    unique_class_target(target)?,
                ))
            })();
            let Some((from, to)) = endpoints else {
                summary.skipped_type_uses += 1;
                continue;
            };
            if from != to
                && evidence.entry((from, to)).or_default().insert((
                    used.file.clone(),
                    used.line,
                    format!("[semantic type:{}] {}", used.role, used.code),
                ))
            {
                summary.projected_type_uses += 1;
            }
        }
    }
    let mut indices: BTreeMap<_, _> = graph
        .edges
        .iter()
        .enumerate()
        .map(|(i, edge)| ((edge.from, edge.to), i))
        .collect();
    for ((from, to), references) in evidence {
        let index = *indices.entry((from, to)).or_insert_with(|| {
            summary.added_edges += 1;
            graph.edges.push(Edge {
                from,
                to,
                refs: vec![],
                count: Some(0),
            });
            graph.edges.len() - 1
        });
        let edge = &mut graph.edges[index];
        let mut existing: BTreeSet<_> = edge
            .refs
            .iter()
            .map(|r| (r.file.clone(), r.line, r.raw.clone()))
            .collect();
        let before = existing.len();
        existing.extend(references);
        // Preserve counts on complete graphs and the unknown count of a legacy
        // sampled graph, rather than inventing a total from its evidence sample.
        if let Some(count) = &mut edge.count {
            *count += (existing.len() - before) as u64;
        }
        edge.refs = existing
            .into_iter()
            .map(|(file, line, raw)| Ref { file, line, raw })
            .collect();
    }
    graph.edges.sort_by_key(|edge| (edge.from, edge.to));
    Ok(summary)
}

/// Use the extraction pipeline's naming rule, retaining only one-to-one source
/// mappings. This covers partial classes and files with several namespaces;
/// guessing the namespace from a call's class would identify the wrong file.
fn source_nodes(
    files: &[SourceFile],
    config: &Config,
    graph: &Graph,
    names: Option<&SourceNames>,
) -> Result<BTreeMap<String, NodeId>, SveloError> {
    let nodes: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::File && !node.name.ends_with("/*"))
        .map(|node| (node.name.as_str(), node.id))
        .collect();
    let mut by_source = BTreeMap::<String, Vec<NodeId>>::new();
    let mut by_node = BTreeMap::<NodeId, usize>::new();
    for file in files {
        let source = strip_root(&file.rel_path, &config.project.source_roots);
        let Some(name) = crate::pipeline::source_node_name(file, &source, names, None)? else {
            continue;
        };
        let Some(&node) = nodes.get(name.as_str()) else {
            continue;
        };
        by_source.entry(source).or_default().push(node);
        *by_node.entry(node).or_default() += 1;
    }
    Ok(by_source
        .into_iter()
        .filter_map(|(source, nodes)| {
            (nodes.len() == 1 && by_node[&nodes[0]] == 1).then(|| (source, nodes[0]))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use svelo_analysis::find_sccs;
    use svelo_core::{CallClass, CallMethod, Cut, MethodCall, Ref, aggregate};

    fn fixture(sources: &[(&str, &str)]) -> (tempfile::TempDir, Vec<SourceFile>, Config, Graph) {
        let root = tempfile::tempdir().unwrap();
        for (path, source) in sources {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        let config = Config::default();
        let files = crate::pipeline::walk_files(root.path(), &config).unwrap();
        let graph = crate::pipeline::build_graph(root.path(), &files, &config)
            .unwrap()
            .0;
        (root, files, config, graph)
    }
    fn class(id: &str, file: &str, graph_node: &str) -> CallClass {
        CallClass {
            language: Some("csharp".into()),
            id: id.into(),
            name: id.into(),
            package: graph_node.rsplit_once('/').map_or("", |(p, _)| p).into(),
            file: file.into(),
            graph_node: graph_node.into(),
            line: 2,
            kind: "class".into(),
            is_abstract: Some(false),
            visibility: Some("public".into()),
            supertypes: vec![],
            supertype_sites: None,
            declaration_files: Some(vec![file.into()]),
        }
    }
    fn call(from: &str, to: &str, file: &str, code: &str) -> MethodCall {
        MethodCall {
            from_class: from.into(),
            from_method: None,
            to_class: Some(to.into()),
            to_method: None,
            target_label: format!("{to}.Run()"),
            dispatch: "static".into(),
            resolution: "project".into(),
            file: file.into(),
            line: 4,
            column: 9,
            code: code.into(),
        }
    }
    fn analysis(classes: Vec<CallClass>, calls: Vec<MethodCall>) -> CallAnalysis {
        CallAnalysis {
            status: "partial".into(),
            files: classes.len(),
            classes,
            calls,
            ..Default::default()
        }
    }
    fn pair(graph: &Graph, from: &str, to: &str) -> bool {
        graph.edges.iter().any(|edge| {
            graph.node_name(edge.from) == Some(from) && graph.node_name(edge.to) == Some(to)
        })
    }

    #[test]
    fn resolved_field_and_signature_types_close_cycles_without_calls() {
        let (_root, files, config, mut graph) = fixture(&[
            ("a/A.cs", "namespace a; class A { b.B field; }"),
            (
                "b/B.cs",
                "namespace b; class B { a.A Return(a.A arg)=>arg; }",
            ),
        ]);
        let mut calls = analysis(
            vec![
                class("a.A", "a/A.cs", "a/A.cs"),
                class("b.B", "b/B.cs", "b/B.cs"),
            ],
            vec![],
        );
        calls.details=Some(serde_json::from_value(serde_json::json!({"definition":"source-types-state/v1","class_states":[],"type_uses":[
            {"from_class":"a.A","from_method":null,"to_class":"b.B","target_label":"b.B","role":"field","resolution":"project","file":"a/A.cs","line":1,"code":"b.B"},
            {"from_class":"b.B","from_method":null,"to_class":"a.A","target_label":"a.A","role":"return","resolution":"project","file":"b/B.cs","line":1,"code":"a.A"}
        ]})).unwrap());
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(pair(&graph, "a/A.cs", "b/B.cs"));
        assert!(pair(&graph, "b/B.cs", "a/A.cs"));
        assert!(
            graph
                .edges
                .iter()
                .all(|e| e.refs.iter().any(|r| r.raw.starts_with("[semantic type:")))
        );
        calls.details.as_mut().unwrap().type_uses[0].resolution = "unresolved".into();
        graph.edges.clear();
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(!pair(&graph, "a/A.cs", "b/B.cs"));
    }

    #[test]
    fn build_names_project_like_a_fresh_extraction_without_one() {
        let (root, files, config, graph) = fixture(&[
            ("a/A.cs", "namespace a; class A { b.B field; }"),
            ("b/B.cs", "namespace b; class B { a.A field; }"),
        ]);
        let (_, names, _) =
            crate::pipeline::build_graph_named(root.path(), &files, &config).unwrap();
        let calls = analysis(
            vec![
                class("a.A", "a/A.cs", "a/A.cs"),
                class("b.B", "b/B.cs", "b/B.cs"),
            ],
            vec![call("a.A", "b.B", "a/A.cs", "b.B.M()")],
        );
        let mut plain = graph.clone();
        let expected = apply_semantic_dependencies(&files, &config, &mut plain, &calls, None);
        let mut named = graph;
        let before = crate::pipeline::extractions::count();
        let result = apply_semantic_dependencies(&files, &config, &mut named, &calls, Some(&names));
        assert_eq!(crate::pipeline::extractions::count(), before);
        assert_eq!(result.unwrap(), expected.unwrap());
        assert_eq!(named, plain);
        assert!(pair(&named, "a/A.cs", "b/B.cs"));
    }

    #[test]
    fn resolved_calls_close_file_and_package_cycles_without_imports() {
        let (_root, files, config, mut graph) = fixture(&[
            // The peers are reached through variables, so no import or
            // qualified name reveals the dependency to the scanner.
            (
                "A.cs",
                "namespace Left;\nclass A { void Run() { var peer = Peer(); peer.Run(); } }",
            ),
            (
                "B.cs",
                "namespace Right;\nclass B { void Run() { var peer = Peer(); peer.Run(); } }",
            ),
        ]);
        assert!(graph.edges.is_empty());
        assert!(find_sccs(&graph).is_empty());
        let calls = analysis(
            vec![
                class("a", "A.cs", "Left/A.cs"),
                class("b", "B.cs", "Right/B.cs"),
            ],
            vec![
                call("a", "b", "A.cs", "Right.B.Run()"),
                call("b", "a", "B.cs", "Left.A.Run()"),
            ],
        );
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert_eq!(
            find_sccs(&graph).len(),
            1,
            "compiler-resolved calls must participate in file SCCs"
        );
        assert_eq!(
            find_sccs(&aggregate(&graph, &Cut::at_depth(&graph, 1))).len(),
            1
        );
        assert_eq!(result.projected_calls, 2);
        assert_eq!(result.added_edges, 2);
        assert_eq!(graph.edges[0].refs[0].file, "A.cs");
        assert_eq!(graph.edges[0].refs[0].line, 4);
        assert!(graph.edges[0].refs[0].raw.contains("[semantic call]"));
        assert!(graph.edges[0].refs[0].raw.contains("Right.B.Run()"));
    }

    #[test]
    fn projection_preserves_import_evidence_and_is_idempotent() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let from = graph.nodes.iter().find(|n| n.name == "P/A.cs").unwrap().id;
        let to = graph.nodes.iter().find(|n| n.name == "P/B.cs").unwrap().id;
        let import = Ref {
            file: "A.cs".into(),
            line: 1,
            raw: "using P.B;".into(),
        };
        graph.edges.push(svelo_core::Edge {
            from,
            to,
            refs: vec![import.clone()],
            count: Some(1),
        });
        let calls = analysis(
            vec![class("a", "A.cs", "P/A.cs"), class("b", "B.cs", "P/B.cs")],
            vec![
                call("a", "b", "A.cs", "B.Run()"),
                call("a", "b", "A.cs", "B.Run()"),
            ],
        );
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].weight(), 2);
        assert!(graph.edges[0].refs.contains(&import));
        let before = graph.clone();
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert_eq!(graph, before);
    }

    #[test]
    fn partial_class_calls_use_actual_caller_and_target_method_files() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\npartial class A {}"),
            (
                "A.Other.cs",
                "namespace P;\npartial class A { void Other() {} }",
            ),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let mut calls = analysis(
            vec![class("a", "A.cs", "P/A.cs"), class("b", "B.cs", "P/B.cs")],
            vec![
                call("a", "b", "A.Other.cs", "B.Run()"),
                call("b", "a", "B.cs", "a.Other()"),
            ],
        );
        calls.calls[1].to_method = Some("a#Other()".into());
        calls.classes[0].declaration_files = Some(vec!["A.cs".into(), "A.Other.cs".into()]);
        calls.methods.push(CallMethod {
            id: "a#Other()".into(),
            class_id: "a".into(),
            name: "Other".into(),
            signature: "Other()".into(),
            file: "A.Other.cs".into(),
            line: 2,
            end_line: None,
            is_static: false,
            complexity: None,
        });
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(pair(&graph, "P/A.Other.cs", "P/B.cs"));
        assert!(pair(&graph, "P/B.cs", "P/A.Other.cs"));
        assert!(!pair(&graph, "P/B.cs", "P/A.cs"));
        assert_eq!(find_sccs(&graph).len(), 1);
    }

    #[test]
    fn external_unresolved_and_ambiguous_targets_never_create_edges() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let mut calls = analysis(
            vec![class("a", "A.cs", "P/A.cs"), class("b", "B.cs", "P/B.cs")],
            vec![
                call("a", "b", "A.cs", "external()"),
                call("a", "b", "A.cs", "unresolved()"),
                call("a", "missing", "A.cs", "missing()"),
                call("a", "a", "A.cs", "self()"),
            ],
        );
        calls.calls[0].resolution = "external".into();
        calls.calls[1].resolution = "unresolved".into();
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(result.skipped_project_calls, 1);
        calls.classes.push(class("b", "A.cs", "P/A.cs"));
        calls.calls = vec![call("a", "b", "A.cs", "ambiguous()")];
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(result.skipped_project_calls, 1);
    }

    #[test]
    fn duplicate_logical_files_are_not_guessed() {
        let (_root, files, config, mut graph) = fixture(&[
            ("first/A.cs", "namespace P;\nclass A {}"),
            ("second/A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let calls = analysis(
            vec![
                class("a", "first/A.cs", "P/A.cs"),
                class("b", "B.cs", "P/B.cs"),
            ],
            vec![call("a", "b", "first/A.cs", "B.Run()")],
        );
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(result.skipped_project_calls, 1);
    }

    #[test]
    fn compiler_supertypes_participate_in_cycles_with_declaration_evidence() {
        let (_root, files, config, mut graph) = fixture(&[
            ("Base.cs", "namespace P;\nclass Base {}"),
            ("Child.cs", "namespace P;\nclass Child : Base {}"),
        ]);
        let mut child = class("child", "Child.cs", "P/Child.cs");
        child.supertypes = vec!["base".into(), "external:System.Object".into()];
        child.supertype_sites = Some(vec![svelo_core::CallSupertypeSite {
            target: "base".into(),
            file: "Child.cs".into(),
            line: 2,
        }]);
        let calls = analysis(
            vec![class("base", "Base.cs", "P/Base.cs"), child],
            vec![call("base", "child", "Base.cs", "new Child()")],
        );
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert_eq!(find_sccs(&graph).len(), 1);
        assert_eq!(result.projected_supertypes, 1);
        let edge = graph
            .edges
            .iter()
            .find(|e| graph.node_name(e.from) == Some("P/Child.cs"))
            .unwrap();
        assert_eq!(edge.refs[0].file, "Child.cs");
        assert_eq!(edge.refs[0].line, 2);
        assert!(edge.refs[0].raw.starts_with("[semantic supertype]"));
    }

    #[test]
    fn partial_supertypes_use_the_base_clause_declaration_file() {
        let (_root, files, config, mut graph) = fixture(&[
            ("Base.cs", "namespace P;\nclass Base {}"),
            ("Child.cs", "namespace P;\npartial class Child {}"),
            (
                "Child.Inheritance.cs",
                "namespace P;\npartial class Child : Base {}",
            ),
        ]);
        let mut child = class("child", "Child.cs", "P/Child.cs");
        child.supertypes = vec!["base".into()];
        child.supertype_sites = Some(vec![svelo_core::CallSupertypeSite {
            target: "base".into(),
            file: "Child.Inheritance.cs".into(),
            line: 2,
        }]);
        let calls = analysis(vec![class("base", "Base.cs", "P/Base.cs"), child], vec![]);
        apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(pair(&graph, "P/Child.Inheritance.cs", "P/Base.cs"));
        assert!(
            !pair(&graph, "P/Child.cs", "P/Base.cs"),
            "first partial declaration does not contain the base clause"
        );
        assert_eq!(graph.edges[0].refs[0].file, "Child.Inheritance.cs");
    }

    #[test]
    fn implicit_constructor_of_a_partial_target_does_not_choose_its_first_file() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\npartial class A {}"),
            ("A.Other.cs", "namespace P;\npartial class A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let mut partial = class("a", "A.cs", "P/A.cs");
        partial.declaration_files = Some(vec!["A.cs".into(), "A.Other.cs".into()]);
        let mut constructor = call("b", "a", "B.cs", "new A()");
        constructor.dispatch = "constructor".into();
        constructor.to_method = Some("a#.ctor()".into());
        let calls = analysis(
            vec![partial, class("b", "B.cs", "P/B.cs")],
            vec![constructor],
        );
        let result =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(
            graph.edges.is_empty(),
            "implicit partial constructors have no unique declaring file"
        );
        assert_eq!(result.skipped_project_calls, 1);
    }

    #[test]
    fn legacy_csharp_supertypes_need_sites_but_java_declarations_are_unique() {
        let (_root, files, config, graph) = fixture(&[
            ("Base.cs", "namespace P;\nclass Base {}"),
            ("Child.cs", "namespace P;\nclass Child : Base {}"),
        ]);
        let mut child = class("child", "Child.cs", "P/Child.cs");
        child.supertypes = vec!["base".into()];
        let mut calls = analysis(vec![class("base", "Base.cs", "P/Base.cs"), child], vec![]);
        let mut csharp = graph.clone();
        let result =
            apply_semantic_dependencies(&files, &config, &mut csharp, &calls, None).unwrap();
        assert!(csharp.edges.is_empty());
        assert_eq!(result.skipped_supertypes, 1);
        calls.classes[1].language = Some("java".into());
        let mut java = graph;
        let result = apply_semantic_dependencies(&files, &config, &mut java, &calls, None).unwrap();
        assert!(pair(&java, "P/Child.cs", "P/Base.cs"));
        assert_eq!(result.projected_supertypes, 1);
    }

    #[test]
    fn a_partial_supertype_has_no_unique_file_target() {
        let (_root, files, config, mut graph) = fixture(&[
            ("Base.cs", "namespace P;\npartial class Base {}"),
            ("Base.Other.cs", "namespace P;\npartial class Base {}"),
            ("Child.cs", "namespace P;\nclass Child : Base {}"),
        ]);
        let mut base = class("base", "Base.cs", "P/Base.cs");
        base.declaration_files = Some(vec!["Base.cs".into(), "Base.Other.cs".into()]);
        let mut child = class("child", "Child.cs", "P/Child.cs");
        child.supertypes = vec!["base".into()];
        child.supertype_sites = Some(vec![svelo_core::CallSupertypeSite {
            target: "base".into(),
            file: "Child.cs".into(),
            line: 2,
        }]);
        let result = apply_semantic_dependencies(
            &files,
            &config,
            &mut graph,
            &analysis(vec![base, child], vec![]),
            None,
        )
        .unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(result.skipped_supertypes, 1);
    }

    #[test]
    fn empty_analysis_is_a_noop_and_preserves_existing_edges() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let from = graph.nodes.iter().find(|n| n.name == "P/A.cs").unwrap().id;
        let to = graph.nodes.iter().find(|n| n.name == "P/B.cs").unwrap().id;
        graph.edges.push(Edge {
            from,
            to,
            refs: vec![Ref {
                file: "A.cs".into(),
                line: 1,
                raw: "using P.B;".into(),
            }],
            count: Some(1),
        });
        let before = graph.clone();
        let summary = apply_semantic_dependencies(
            &files,
            &config,
            &mut graph,
            &CallAnalysis::default(),
            None,
        )
        .unwrap();
        assert_eq!(summary, ProjectionSummary::default());
        assert_eq!(graph, before);
    }

    #[test]
    fn projection_is_deterministic_across_input_order_and_disambiguates_columns() {
        let (_root, files, config, base_graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
            ("C.cs", "namespace P;\nclass C {}"),
        ]);
        let mut c1 = call("a", "b", "A.cs", "B.First()");
        c1.column = 4;
        let mut c2 = call("a", "b", "A.cs", "B.Second()");
        c2.column = 18;
        let c3 = call("b", "c", "B.cs", "C.Run()");
        let c4 = call("c", "a", "C.cs", "A.Run()");
        let forward = analysis(
            vec![
                class("a", "A.cs", "P/A.cs"),
                class("b", "B.cs", "P/B.cs"),
                class("c", "C.cs", "P/C.cs"),
            ],
            vec![c1.clone(), c2.clone(), c3.clone(), c4.clone()],
        );
        let reversed = analysis(
            vec![
                class("c", "C.cs", "P/C.cs"),
                class("b", "B.cs", "P/B.cs"),
                class("a", "A.cs", "P/A.cs"),
            ],
            vec![c4, c3, c2, c1],
        );

        let mut g_fwd = base_graph.clone();
        let mut g_rev = base_graph;
        let s_fwd =
            apply_semantic_dependencies(&files, &config, &mut g_fwd, &forward, None).unwrap();
        let s_rev =
            apply_semantic_dependencies(&files, &config, &mut g_rev, &reversed, None).unwrap();
        assert_eq!(s_fwd, s_rev);
        assert_eq!(s_fwd.projected_calls, 4);
        assert_eq!(g_fwd, g_rev);

        let ab_edge = g_fwd
            .edges
            .iter()
            .find(|e| {
                g_fwd.node_name(e.from) == Some("P/A.cs") && g_fwd.node_name(e.to) == Some("P/B.cs")
            })
            .unwrap();
        assert_eq!(ab_edge.refs.len(), 2);
        assert_eq!(ab_edge.count, Some(2));
    }

    #[test]
    fn merging_preserves_none_count_and_counts_only_new_refs() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let a = graph.nodes.iter().find(|n| n.name == "P/A.cs").unwrap().id;
        let b = graph.nodes.iter().find(|n| n.name == "P/B.cs").unwrap().id;
        graph.edges.push(Edge {
            from: a,
            to: b,
            refs: vec![Ref {
                file: "A.cs".into(),
                line: 1,
                raw: "using P.B;".into(),
            }],
            count: None,
        });
        graph.edges.push(Edge {
            from: b,
            to: a,
            refs: vec![Ref {
                file: "B.cs".into(),
                line: 1,
                raw: "using P.A;".into(),
            }],
            count: Some(5),
        });
        let calls = analysis(
            vec![class("a", "A.cs", "P/A.cs"), class("b", "B.cs", "P/B.cs")],
            vec![
                call("a", "b", "A.cs", "B.Run()"),
                call("b", "a", "B.cs", "A.Run()"),
                call("b", "a", "B.cs", "A.Run()"),
            ],
        );
        let summary =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert_eq!(summary.added_edges, 0);
        assert_eq!(summary.projected_calls, 2);

        let ab = graph
            .edges
            .iter()
            .find(|e| e.from == a && e.to == b)
            .unwrap();
        let ba = graph
            .edges
            .iter()
            .find(|e| e.from == b && e.to == a)
            .unwrap();
        assert_eq!(ab.count, None);
        assert_eq!(ab.refs.len(), 2);
        assert_eq!(ba.count, Some(6));
        assert_eq!(ba.refs.len(), 2);
    }

    #[test]
    fn ambiguous_type_uses_and_mismatched_methods_are_skipped() {
        let (_root, files, config, mut graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let mut partial_b = class("b", "B.cs", "P/B.cs");
        partial_b.declaration_files = Some(vec!["B.cs".into(), "B.Extra.cs".into()]);
        let mut mismatch = call("a", "b", "A.cs", "B.Run()");
        mismatch.to_method = Some("wrong#M()".into());

        let mut calls = analysis(
            vec![class("a", "A.cs", "P/A.cs"), partial_b],
            vec![mismatch],
        );
        calls.methods.push(CallMethod {
            id: "wrong#M()".into(),
            class_id: "a".into(),
            name: "M".into(),
            signature: "M()".into(),
            file: "A.cs".into(),
            line: 2,
            end_line: None,
            is_static: false,
            complexity: None,
        });
        calls.details = Some(
            serde_json::from_value(serde_json::json!({
                "definition": "source-types-state/v1",
                "class_states": [],
                "type_uses": [
                    {"from_class":"a","from_method":null,"to_class":"b","target_label":"b","role":"field","resolution":"project","file":"A.cs","line":2,"code":"B"},
                    {"from_class":"a","from_method":null,"to_class":"missing","target_label":"missing","role":"field","resolution":"project","file":"A.cs","line":3,"code":"Missing"},
                    {"from_class":"a","from_method":null,"to_class":"a","target_label":"a","role":"field","resolution":"project","file":"A.cs","line":4,"code":"A"}
                ]
            }))
            .unwrap(),
        );
        let summary =
            apply_semantic_dependencies(&files, &config, &mut graph, &calls, None).unwrap();
        assert!(graph.edges.is_empty());
        assert_eq!(summary.skipped_project_calls, 1);
        assert_eq!(summary.skipped_type_uses, 2);
        assert_eq!(summary.projected_type_uses, 0);
    }

    #[test]
    fn integrate_graph_and_named_populate_semantic_coverage_deterministically() {
        let (empty_root, empty_files, empty_cfg, mut empty_graph) = fixture(&[]);
        integrate_graph(
            empty_root.path(),
            &empty_files,
            &empty_cfg,
            &mut empty_graph,
        )
        .unwrap();
        assert!(empty_graph.semantic.is_some());
        assert!(empty_graph.edges.is_empty());

        let (root, files, config, graph) = fixture(&[
            ("src/lib.rs", "mod b;\npub fn entry() { b::work(); }\n"),
            ("src/b.rs", "pub fn work() {}\n"),
        ]);
        let (_, names, _) =
            crate::pipeline::build_graph_named(root.path(), &files, &config).unwrap();
        let mut g_plain = graph.clone();
        let mut g_named = graph;
        integrate_graph(root.path(), &files, &config, &mut g_plain).unwrap();
        integrate_graph_named(root.path(), &files, &config, &mut g_named, Some(&names)).unwrap();
        assert!(g_plain.semantic.is_some());
        assert_eq!(g_plain, g_named);
    }

    #[test]
    fn apply_semantic_dependencies_scales_linearly_with_call_count() {
        let (_root, files, config, base_graph) = fixture(&[
            ("A.cs", "namespace P;\nclass A {}"),
            ("B.cs", "namespace P;\nclass B {}"),
        ]);
        let make_calls = |n: u32| {
            let calls = (0..n)
                .map(|i| {
                    let mut c = call("a", "b", "A.cs", &format!("B.M{i}()"));
                    c.line = i + 1;
                    c.column = (i % 40) + 1;
                    c
                })
                .collect();
            analysis(
                vec![class("a", "A.cs", "P/A.cs"), class("b", "B.cs", "P/B.cs")],
                calls,
            )
        };
        let small = make_calls(200);
        let large = make_calls(800);
        let (t_small, t_large) = svelo_test_support::test_clock::fastest_pair(
            3,
            || {
                let mut g = base_graph.clone();
                let s = apply_semantic_dependencies(&files, &config, &mut g, &small, None).unwrap();
                assert_eq!(s.projected_calls, 200);
            },
            || {
                let mut g = base_graph.clone();
                let s = apply_semantic_dependencies(&files, &config, &mut g, &large, None).unwrap();
                assert_eq!(s.projected_calls, 800);
            },
        );
        let ratio = t_large / t_small;
        assert!(
            ratio < 8.0,
            "expected linear projection ratio < 8.0, got {ratio:.2}"
        );
    }
}
