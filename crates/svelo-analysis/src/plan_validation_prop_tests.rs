//! Seeded differential property tests for `validate_plan` and `verify_refactoring_brief`.
//!
//! Uses a deterministic LCG over realistic file-level graphs with declared
//! layers and dependency rules to cross-check fast-path plan validation and
//! brief verification against independent post-transform full analysis.

use std::collections::{BTreeSet, HashMap, HashSet};

use svelo_core::{
    Cut, DenyCycles, DependencyRule, Edge, Graph, LayerConfig, LayerOrigin, Node, NodeId, NodeKind,
    Ref, ReviewConfig, Severity, aggregate,
};

use crate::plan_validation::{PlanFindingKind, PlanRules, PlanStatus, validate_plan};
use crate::refactoring_brief::{BriefMeta, build_refactoring_brief};
use crate::refactoring_brief_verify::{
    BriefCheckStatus, BriefVerificationResult, verify_refactoring_brief,
};
use crate::scc::{Scc, find_sccs};
use crate::simulate::{SimNodeKind, SimOp, apply_ops, subtree, translate_cut};

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

struct Fixture {
    graph: Graph,
    layers: Vec<LayerConfig>,
    rules: Vec<DependencyRule>,
}

impl Fixture {
    fn generate(rng: &mut Lcg) -> Self {
        let layer_names = ["app", "domain", "core"];
        let mut nodes = Vec::new();
        let mut file_ids = Vec::new();
        for layer in layer_names {
            let lid = NodeId(nodes.len() as u32);
            nodes.push(Node {
                id: lid,
                name: layer.into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            });
            for m in 0..2 {
                let mid = NodeId(nodes.len() as u32);
                let mname = format!("{layer}/m{m}");
                nodes.push(Node {
                    id: mid,
                    name: mname.clone(),
                    kind: NodeKind::Module,
                    parent: Some(lid),
                    lang: None,
                });
                for f in 0..2 {
                    let fid = NodeId(nodes.len() as u32);
                    nodes.push(Node {
                        id: fid,
                        name: format!("{mname}/f{f}.ts"),
                        kind: NodeKind::File,
                        parent: Some(mid),
                        lang: Some("ts".into()),
                    });
                    file_ids.push(fid);
                }
            }
        }
        let edges = random_file_edges(rng, &nodes, &file_ids);
        let graph = Graph {
            schema_version: 1,
            root: "/prop".into(),
            nodes,
            edges,
            semantic: None,
            review_kpis: None,
        };
        Self {
            graph,
            layers: default_layers(),
            rules: random_rules(rng),
        }
    }

    fn random_ops(&self, rng: &mut Lcg, count: usize, allow_merge: bool) -> Vec<SimOp> {
        let mut cur = self.graph.clone();
        let mut ops = Vec::with_capacity(count);
        for step in 0..count {
            for _ in 0..16 {
                let Some(op) = Self::pick_candidate_op(rng, &cur, step, allow_merge) else {
                    continue;
                };
                if let Ok(next) = apply_ops(&cur, std::slice::from_ref(&op)) {
                    cur = next;
                    ops.push(op);
                    break;
                }
            }
        }
        ops
    }

    fn pick_candidate_op(
        rng: &mut Lcg,
        cur: &Graph,
        step: usize,
        allow_merge: bool,
    ) -> Option<SimOp> {
        let roots: Vec<&str> = cur
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Module && n.parent.is_none())
            .map(|n| n.name.as_str())
            .collect();
        let mods: Vec<&str> = cur
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Module && n.parent.is_some())
            .map(|n| n.name.as_str())
            .collect();
        let files: Vec<&str> = cur
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::File)
            .map(|n| n.name.as_str())
            .collect();
        if mods.is_empty() || files.len() < 2 {
            return None;
        }
        let choice = rng.range(if allow_merge { 5 } else { 4 });
        match choice {
            0 => {
                let base = if rng.chance(1, 2) {
                    mods[rng.range(mods.len())].to_string()
                } else {
                    format!("{}/nmod{step}", roots[rng.range(roots.len())])
                };
                Some(SimOp::AddNode {
                    node: format!("{base}/n{step}.ts"),
                    kind: Some(SimNodeKind::File),
                })
            }
            1 => Some(Self::pick_move_op(rng, &roots, &mods, &files)),
            2 => Self::pick_add_edge_op(rng, &files),
            3 => Some(Self::pick_cut_op(rng, cur, &mods, &files)),
            _ => Self::pick_merge_op(rng, &mods, &files),
        }
    }

    fn pick_add_edge_op(rng: &mut Lcg, files: &[&str]) -> Option<SimOp> {
        let from = files[rng.range(files.len())];
        if rng.chance(1, 4)
            && let Some((dir, _)) = from.rsplit_once('/')
        {
            let prefix = format!("{dir}/");
            if let Some(&sibling) = files
                .iter()
                .find(|&&f| f != from && f.starts_with(prefix.as_str()))
            {
                return Some(SimOp::AddEdge {
                    from: from.into(),
                    to: sibling.into(),
                });
            }
        }
        let to = files[rng.range(files.len())];
        (from != to).then(|| SimOp::AddEdge {
            from: from.into(),
            to: to.into(),
        })
    }

    fn pick_move_op(rng: &mut Lcg, roots: &[&str], mods: &[&str], files: &[&str]) -> SimOp {
        if rng.chance(1, 2) {
            SimOp::MoveNode {
                node: mods[rng.range(mods.len())].into(),
                new_parent: roots[rng.range(roots.len())].into(),
            }
        } else {
            SimOp::MoveNode {
                node: files[rng.range(files.len())].into(),
                new_parent: mods[rng.range(mods.len())].into(),
            }
        }
    }

    fn pick_cut_op(rng: &mut Lcg, cur: &Graph, mods: &[&str], files: &[&str]) -> SimOp {
        if !cur.edges.is_empty() && rng.chance(3, 4) {
            let edge = &cur.edges[rng.range(cur.edges.len())];
            let from = cur.node_name(edge.from).unwrap_or("");
            let to = cur.node_name(edge.to).unwrap_or("");
            if rng.chance(1, 2) {
                return SimOp::CutEdge {
                    from: from.into(),
                    to: to.into(),
                };
            }
            if let (Some(fm), Some(tm)) = (from.rsplit_once('/'), to.rsplit_once('/'))
                && fm.0 != tm.0
            {
                return SimOp::CutEdge {
                    from: fm.0.into(),
                    to: tm.0.into(),
                };
            }
        }
        let from = mods[rng.range(mods.len())];
        let to = if mods.len() > 1 {
            mods[rng.range(mods.len())]
        } else {
            files[0]
        };
        SimOp::CutEdge {
            from: from.into(),
            to: to.into(),
        }
    }

    fn pick_merge_op(rng: &mut Lcg, mods: &[&str], files: &[&str]) -> Option<SimOp> {
        let pool = if rng.chance(1, 2) && mods.len() >= 2 {
            mods
        } else {
            files
        };
        let a = pool[rng.range(pool.len())];
        let b = pool[rng.range(pool.len())];
        (a != b).then(|| SimOp::Merge {
            survivor: a.into(),
            absorbed: b.into(),
        })
    }
}

fn random_file_edges(rng: &mut Lcg, nodes: &[Node], file_ids: &[NodeId]) -> Vec<Edge> {
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    let target_count = 3 + rng.range(8);
    for _ in 0..target_count {
        let from = file_ids[rng.range(file_ids.len())];
        let to = file_ids[rng.range(file_ids.len())];
        if from == to || !seen.insert((from, to)) {
            continue;
        }
        edges.push(Edge {
            from,
            to,
            refs: vec![Ref {
                file: nodes[from.0 as usize].name.clone(),
                line: 1,
                raw: format!("import {}", nodes[to.0 as usize].name),
            }],
            count: Some(1),
        });
    }
    edges
}

fn default_layers() -> Vec<LayerConfig> {
    vec![
        LayerConfig {
            name: "app".into(),
            contains: vec!["app/**".into()],
            may_depend_on: vec!["domain".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "domain".into(),
            contains: vec!["domain/**".into()],
            may_depend_on: vec!["core".into()],
            origin: LayerOrigin::Declared,
        },
        LayerConfig {
            name: "core".into(),
            contains: vec!["core/**".into()],
            may_depend_on: vec![],
            origin: LayerOrigin::Declared,
        },
    ]
}

fn random_rules(rng: &mut Lcg) -> Vec<DependencyRule> {
    let mut rules = vec![DependencyRule {
        name: "no-core-app".into(),
        from: vec!["core/**".into()],
        to: vec!["app/**".into()],
        severity: Severity::Error,
        message: String::new(),
    }];
    if rng.chance(1, 2) {
        rules.push(DependencyRule {
            name: "no-f1-domain".into(),
            from: vec!["**/f1.ts".into()],
            to: vec!["domain/**".into()],
            severity: Severity::Error,
            message: "keep f1 off domain".into(),
        });
    }
    rules
}

struct OracleExpectation {
    new_mod_cycle: bool,
    new_file_cycle: bool,
    new_layer: bool,
    new_dep: bool,
    scc_before: u32,
    scc_after: u32,
}

impl OracleExpectation {
    fn evaluate(
        before: &Graph,
        after: &Graph,
        ops: &[SimOp],
        layers: &[LayerConfig],
        rules: &[DependencyRule],
        deny_cycles: DenyCycles,
    ) -> Self {
        let cut = Cut::at_depth(before, 1);
        let after_cut = translate_cut(before, after, &cut, ops);
        let before_view = aggregate(before, &cut);
        let after_view = aggregate(after, &after_cut);
        let merged = trace_merged_ids(before, after, ops);

        let before_mod_sccs = find_sccs(&before_view);
        let after_mod_sccs = find_sccs(&after_view);
        let before_mod_ids = scc_source_id_sets(&before_view, before, &before_mod_sccs);
        let after_mod_ids = scc_source_id_sets(&after_view, after, &after_mod_sccs);
        let new_mod_cycle = has_new_scc(&before_mod_ids, &after_mod_ids, &merged);

        let new_file_cycle = deny_cycles == DenyCycles::File
            && Self::has_new_file_cycle(before, after, &before_mod_ids, &after_mod_ids, &merged);

        let known_layer: HashSet<_> = violating_layer_file_edges(before, &before_view, layers)
            .into_iter()
            .map(|(lf, lt, u, v)| (lf, lt, map_id(&merged, u), map_id(&merged, v)))
            .collect();
        let new_layer = violating_layer_file_edges(after, &after_view, layers)
            .iter()
            .any(|key| !known_layer.contains(key));

        let known_dep: HashSet<_> = dep_violation_ids(before, rules)
            .into_iter()
            .map(|(r, u, v)| (r, map_id(&merged, u), map_id(&merged, v)))
            .collect();
        let new_dep = dep_violation_ids(after, rules)
            .iter()
            .any(|key| !known_dep.contains(key));

        Self {
            new_mod_cycle,
            new_file_cycle,
            new_layer,
            new_dep,
            scc_before: before_mod_sccs.len() as u32,
            scc_after: after_mod_sccs.len() as u32,
        }
    }

    fn has_new_file_cycle(
        before: &Graph,
        after: &Graph,
        before_mod_ids: &[Vec<NodeId>],
        after_mod_ids: &[Vec<NodeId>],
        merged: &HashMap<NodeId, NodeId>,
    ) -> bool {
        let b_mod_set: HashSet<&Vec<NodeId>> = before_mod_ids.iter().collect();
        let a_mod_set: HashSet<&Vec<NodeId>> = after_mod_ids.iter().collect();
        let b_only: Vec<_> = scc_source_id_sets(before, before, &find_sccs(before))
            .into_iter()
            .filter(|s| !b_mod_set.contains(s))
            .collect();
        let a_only: Vec<_> = scc_source_id_sets(after, after, &find_sccs(after))
            .into_iter()
            .filter(|s| !a_mod_set.contains(s))
            .collect();
        has_new_scc(&b_only, &a_only, merged)
    }

    fn expected_status(&self) -> PlanStatus {
        if self.new_mod_cycle || self.new_file_cycle || self.new_layer || self.new_dep {
            PlanStatus::Fail
        } else {
            PlanStatus::Pass
        }
    }
}

fn map_id(merged: &HashMap<NodeId, NodeId>, id: NodeId) -> NodeId {
    merged.get(&id).copied().unwrap_or(id)
}

fn trace_merged_ids(before: &Graph, after: &Graph, ops: &[SimOp]) -> HashMap<NodeId, NodeId> {
    let after_by_name: HashMap<&str, NodeId> = after
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.id))
        .collect();
    let kept: HashSet<NodeId> = after.nodes.iter().map(|n| n.id).collect();
    let mut out = HashMap::new();
    for node in before.nodes.iter().filter(|n| !kept.contains(&n.id)) {
        let mut name = node.name.clone();
        for op in ops {
            let (old, new) = match op {
                SimOp::MoveNode { node, new_parent } => {
                    let base = node.rsplit('/').next().unwrap_or(node);
                    (node.as_str(), format!("{new_parent}/{base}"))
                }
                SimOp::Merge { survivor, absorbed } => (absorbed.as_str(), survivor.clone()),
                _ => continue,
            };
            if let Some(rest) = name.strip_prefix(old)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                name = format!("{new}{rest}");
            }
        }
        if let Some(&id) = after_by_name.get(name.as_str()) {
            out.insert(node.id, id);
        }
    }
    out
}

fn scc_source_id_sets(view: &Graph, source: &Graph, sccs: &[Scc]) -> Vec<Vec<NodeId>> {
    let ids: HashMap<&str, NodeId> = source
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.id))
        .collect();
    sccs.iter()
        .map(|scc| {
            let mut set: Vec<NodeId> = scc
                .node_ids
                .iter()
                .filter_map(|id| view.node_name(*id).and_then(|name| ids.get(name).copied()))
                .collect();
            set.sort_unstable();
            set
        })
        .collect()
}

fn has_new_scc(
    before: &[Vec<NodeId>],
    after: &[Vec<NodeId>],
    merged: &HashMap<NodeId, NodeId>,
) -> bool {
    let before_exact: HashSet<&Vec<NodeId>> = before.iter().collect();
    let before_sets: Vec<HashSet<NodeId>> = before
        .iter()
        .map(|ids| ids.iter().map(|&id| map_id(merged, id)).collect())
        .collect();
    after.iter().any(|ids| {
        !before_exact.contains(ids)
            && !before_sets
                .iter()
                .any(|base| ids.iter().all(|id| base.contains(id)))
    })
}

fn violating_layer_file_edges(
    graph: &Graph,
    view: &Graph,
    layers: &[LayerConfig],
) -> HashSet<(String, String, NodeId, NodeId)> {
    let visible_names: HashSet<&str> = view.nodes.iter().map(|n| n.name.as_str()).collect();
    let by_id: HashMap<NodeId, &Node> = graph.nodes.iter().map(|n| (n.id, n)).collect();
    let layer_of = |name: &str| -> Option<&str> {
        let (root, _) = name.split_once('/')?;
        layers
            .iter()
            .find(|l| l.name == root)
            .map(|l| l.name.as_str())
    };
    let mut owner_layer: HashMap<NodeId, (&str, &str)> = HashMap::new();
    for node in &graph.nodes {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if visible_names.contains(n.name.as_str()) {
                if let Some(layer) = layer_of(&n.name) {
                    owner_layer.insert(node.id, (n.name.as_str(), layer));
                }
                break;
            }
            cur = n.parent.and_then(|p| by_id.get(&p).copied());
        }
    }
    let allowed: HashMap<&str, HashSet<&str>> = layers
        .iter()
        .map(|l| {
            (
                l.name.as_str(),
                l.may_depend_on.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    let mut out = HashSet::new();
    for edge in &graph.edges {
        let (Some(&(vu, lu)), Some(&(vv, lv))) =
            (owner_layer.get(&edge.from), owner_layer.get(&edge.to))
        else {
            continue;
        };
        if vu != vv && lu != lv && !allowed[lu].contains(lv) {
            out.insert((lu.to_string(), lv.to_string(), edge.from, edge.to));
        }
    }
    out
}

fn dep_violation_ids(graph: &Graph, rules: &[DependencyRule]) -> HashSet<(String, NodeId, NodeId)> {
    let has_f1_rule = rules.iter().any(|r| r.name == "no-f1-domain");
    let mut out = HashSet::new();
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (graph.node_name(edge.from), graph.node_name(edge.to)) else {
            continue;
        };
        if from.starts_with("core/") && to.starts_with("app/") {
            out.insert(("no-core-app".to_string(), edge.from, edge.to));
        }
        if has_f1_rule && (from == "f1.ts" || from.ends_with("/f1.ts")) && to.starts_with("domain/")
        {
            out.insert(("no-f1-domain".to_string(), edge.from, edge.to));
        }
    }
    out
}

#[derive(Default)]
struct CoverageStats {
    pass: usize,
    fail: usize,
    mod_cycles: usize,
    file_cycles: usize,
    layers: usize,
    deps: usize,
    op_kinds: HashSet<&'static str>,
}

impl CoverageStats {
    fn record(&mut self, ops: &[SimOp], status: PlanStatus, exp: &OracleExpectation) {
        if status == PlanStatus::Pass {
            self.pass += 1;
        } else {
            self.fail += 1;
        }
        self.mod_cycles += usize::from(exp.new_mod_cycle);
        self.file_cycles += usize::from(exp.new_file_cycle);
        self.layers += usize::from(exp.new_layer);
        self.deps += usize::from(exp.new_dep);
        for op in ops {
            let tag = match op {
                SimOp::AddNode { .. } => "add_node",
                SimOp::MoveNode { .. } => "move_node",
                SimOp::Merge { .. } => "merge",
                SimOp::AddEdge { .. } => "add_edge",
                SimOp::CutEdge { .. } => "cut_edge",
            };
            self.op_kinds.insert(tag);
        }
    }
}

#[test]
fn validate_plan_matches_post_transform_oracle_across_seeded_plans() {
    let mut rng = Lcg::new(0x5EED_CAFE_0001);
    let mut stats = CoverageStats::default();

    for case in 0..380usize {
        let fx = Fixture::generate(&mut rng);
        let op_count = 1 + rng.range(4);
        let ops = fx.random_ops(&mut rng, op_count, true);
        assert!(!ops.is_empty(), "case {case}: generator produced 0 ops");

        let deny_cycles = if case % 2 == 0 {
            DenyCycles::Module
        } else {
            DenyCycles::File
        };
        let cut = Cut::at_depth(&fx.graph, 1);
        let after = apply_ops(&fx.graph, &ops).expect("generated ops must apply");
        let exp = OracleExpectation::evaluate(
            &fx.graph,
            &after,
            &ops,
            &fx.layers,
            &fx.rules,
            deny_cycles,
        );
        let actual = validate_plan(
            &fx.graph,
            &cut,
            &ops,
            &fx.layers,
            &PlanRules {
                deny_cycles,
                dependency_rules: &fx.rules,
            },
            &ReviewConfig::default(),
        )
        .expect("validate_plan");

        let has_kind = |k| actual.introduced_findings.iter().any(|f| f.kind == k);
        assert_eq!(
            actual.status,
            exp.expected_status(),
            "case {case} ops={ops:?} actual={actual:?}"
        );
        assert_eq!(
            has_kind(PlanFindingKind::ModuleCycle),
            exp.new_mod_cycle,
            "case {case}"
        );
        assert_eq!(
            has_kind(PlanFindingKind::FileCycle),
            exp.new_file_cycle,
            "case {case}"
        );
        assert_eq!(
            has_kind(PlanFindingKind::LayerViolation),
            exp.new_layer,
            "case {case}"
        );
        assert_eq!(
            has_kind(PlanFindingKind::DependencyRule),
            exp.new_dep,
            "case {case}"
        );
        assert_eq!(actual.scc_count_before, exp.scc_before, "case {case}");
        assert_eq!(actual.scc_count_after, exp.scc_after, "case {case}");

        stats.record(&ops, actual.status, &exp);
    }

    assert!(stats.pass >= 50, "too few passes: {}", stats.pass);
    assert!(stats.fail >= 50, "too few fails: {}", stats.fail);
    assert!(stats.mod_cycles > 0 && stats.file_cycles > 0);
    assert!(stats.layers > 0 && stats.deps > 0);
    assert_eq!(
        stats.op_kinds.len(),
        5,
        "all 5 SimOps must run: {:?}",
        stats.op_kinds
    );
}

fn check_failed(res: &BriefVerificationResult, name: &str) -> bool {
    res.checks
        .iter()
        .any(|c| c.check == name && c.status == BriefCheckStatus::Fail)
}

fn has_subtree_edge(graph: &Graph, from: &str, to: &str) -> bool {
    let Some(f) = graph.nodes.iter().find(|n| n.name == from) else {
        return false;
    };
    let Some(t) = graph.nodes.iter().find(|n| n.name == to) else {
        return false;
    };
    let fsub = subtree(graph, f.id);
    let tsub = subtree(graph, t.id);
    graph
        .edges
        .iter()
        .any(|e| fsub.contains(&e.from) && tsub.contains(&e.to))
}

fn assert_brief_op_checks_match_graph(
    brief: &crate::refactoring_brief::RefactoringBrief,
    after: &Graph,
    res: &BriefVerificationResult,
    case: usize,
) {
    let names: BTreeSet<&str> = after.nodes.iter().map(|n| n.name.as_str()).collect();
    let expected_removed_fail = brief
        .target_invariants
        .removed_edges
        .iter()
        .any(|e| has_subtree_edge(after, &e.from, &e.to));
    assert_eq!(
        check_failed(res, "removed_edge"),
        expected_removed_fail,
        "case {case}: removed_edge mismatch"
    );
    let expected_merge_fail = brief
        .target_invariants
        .merged_nodes
        .iter()
        .any(|m| names.contains(m.absorbed.as_str()) || !names.contains(m.survivor.as_str()));
    assert_eq!(
        check_failed(res, "merged_node"),
        expected_merge_fail,
        "case {case}: merged_node mismatch"
    );
    let expected_reloc_fail = brief
        .target_invariants
        .relocated_nodes
        .iter()
        .any(|r| names.contains(r.old_name.as_str()) || !names.contains(r.new_name.as_str()));
    assert_eq!(
        check_failed(res, "relocated_node"),
        expected_reloc_fail,
        "case {case}: relocated_node mismatch"
    );
}

#[test]
fn verify_brief_invariants_hold_across_seeded_refactorings() {
    let mut rng = Lcg::new(0xBEEF_5EED_0002);
    let mut verified_clean = 0usize;
    let mut verified_resolved_cycle = 0usize;
    let mut verified_drift_fail = 0usize;

    for case in 0..120usize {
        let fx = Fixture::generate(&mut rng);
        let op_count = 1 + rng.range(3);
        let ops = fx.random_ops(&mut rng, op_count, case % 4 == 0);
        let cut = Cut::at_depth(&fx.graph, 1);
        let meta = BriefMeta {
            view_depth: 1,
            deny_cycles: if case % 2 == 0 {
                DenyCycles::Module
            } else {
                DenyCycles::File
            },
            ..Default::default()
        };
        let brief = build_refactoring_brief(&fx.graph, &cut, &ops, &fx.layers, &fx.rules, meta)
            .expect("build_refactoring_brief");
        let after = apply_ops(&fx.graph, &ops).expect("apply_ops");
        let after_cut = translate_cut(&fx.graph, &after, &cut, &ops);
        let res = verify_refactoring_brief(&brief, &after, &after_cut, &fx.layers, &fx.rules)
            .expect("verify_refactoring_brief");

        assert_brief_op_checks_match_graph(&brief, &after, &res, case);
        if res.status == BriefCheckStatus::Pass {
            verified_clean += 1;
            if !brief.target_invariants.resolved_cycles.is_empty() {
                verified_resolved_cycle += 1;
                // Replaying against the untouched base graph must fail `resolved_cycle`.
                let base_res =
                    verify_refactoring_brief(&brief, &fx.graph, &cut, &fx.layers, &fx.rules)
                        .expect("verify base");
                assert_eq!(base_res.status, BriefCheckStatus::Fail, "case {case}");
                assert!(check_failed(&base_res, "resolved_cycle"), "case {case}");
                verified_drift_fail += 1;
            }
        }
    }

    assert!(
        verified_clean >= 25,
        "too few passing briefs: {verified_clean}"
    );
    assert!(
        verified_resolved_cycle >= 3,
        "too few resolved-cycle briefs: {verified_resolved_cycle}"
    );
    assert_eq!(verified_drift_fail, verified_resolved_cycle);
}
