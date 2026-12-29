//! Unit tests for Services tree layout geometry (`services_ui/layout.rs`).
// SPEC: R7

use super::layout::{Layout, Link, Node, Side, layout};

fn node(id: &str, name: &str, parent: Option<usize>) -> Node {
    Node {
        id: id.into(),
        name: name.into(),
        parent,
    }
}

fn link(from: usize, to: usize, key: &str, side: Option<Side>) -> Link {
    Link {
        from,
        to,
        key: key.into(),
        side,
    }
}

fn assert_rows_non_overlapping(l: &Layout) {
    assert!(l.h > 0.0);
    for pair in l.rows.windows(2) {
        let bottom = pair[0].y + l.h / 2.0;
        let top = pair[1].y - l.h / 2.0;
        assert!(
            bottom < top,
            "rows {} and {} overlap: bottom={bottom}, top={top}",
            pair[0].node,
            pair[1].node
        );
    }
}

// SPEC: R7
#[test]
fn empty_tree_returns_default_layout() {
    assert_eq!(layout(&[], &[], 0.0), Layout::default());
    assert_eq!(layout(&[], &[], 1200.0), Layout::default());
}

// SPEC: R7
#[test]
fn single_node_places_exact_geometry_with_zero_connectors_or_routes() {
    let nodes = [node("svc:api", "api", None)];
    let l = layout(&nodes, &[], 0.0);
    assert_eq!(l.rows.len(), 1);
    assert_eq!(l.rows[0].node, 0);
    assert_eq!(l.rows[0].indent, 0.0);
    assert_eq!(l.w, 400.0);
    assert_eq!(l.h, 28.0);
    assert!(!l.compact);
    assert_eq!(l.rows[0].x, 24.0 + 400.0 / 2.0);
    assert_eq!(l.rows[0].y, 38.0);
    assert_eq!(l.relation_x, 24.0 + 400.0 + 24.0 + 194.0);
    assert_eq!(l.width, l.relation_x + 194.0 + 24.0);
    assert_eq!(l.height, 38.0 + 14.0 + 24.0);
    assert!(l.hierarchy.is_empty());
    assert!(l.routes.is_empty());
}

// SPEC: R7
#[test]
fn multi_level_hierarchy_orders_parents_first_and_builds_non_overlapping_rails() {
    let nodes = [
        node("g:root", "root", None),
        node("s:child_b", "beta", Some(0)),
        node("s:child_a", "alpha", Some(0)),
        node("s:grand", "grand", Some(2)),
    ];
    let l = layout(&nodes, &[], 1000.0);
    assert_rows_non_overlapping(&l);

    let order: Vec<usize> = l.rows.iter().map(|r| r.node).collect();
    assert_eq!(order, vec![0, 2, 3, 1]);
    let indents: Vec<f32> = l.rows.iter().map(|r| r.indent).collect();
    assert_eq!(indents, vec![0.0, 18.0, 36.0, 18.0]);

    // Three child rows yield three L-shaped hierarchy rails connecting parent to child.
    assert_eq!(l.hierarchy.len(), 3);
    for (rail, row) in l.hierarchy.iter().zip(l.rows.iter().skip(1)) {
        let parent_idx = nodes[row.node].parent.unwrap();
        let parent_row = l.rows.iter().find(|r| r.node == parent_idx).unwrap();
        let expected_rail_x = 24.0 + parent_row.indent + 9.0;
        assert_eq!(rail[0].x, expected_rail_x);
        assert_eq!(rail[0].y, parent_row.y + 8.0);
        assert_eq!(rail[1].x, expected_rail_x);
        assert_eq!(rail[1].y, row.y);
        assert_eq!(rail[2].x, 24.0 + row.indent + 7.0);
        assert_eq!(rail[2].y, row.y);
    }
}

// SPEC: R7
#[test]
fn viewport_width_regimes_shrink_narrow_panes_and_cap_wide_rows() {
    // Depth 7 forces min_label = 300 + 7 * 18 = 426 > 400.
    let mut deep = vec![node("n0", "n0", None)];
    for i in 1..=7 {
        deep.push(node(&format!("n{i}"), &format!("n{i}"), Some(i - 1)));
    }
    let unknown = layout(&deep, &[], 0.0);
    assert_eq!(unknown.w, 426.0);
    assert!(!unknown.compact);

    let wide = layout(&deep, &[], 2400.0);
    assert_eq!(wide.w, 700.0);
    assert!(!wide.compact);
    assert!((wide.width - 2400.0).abs() < 0.01);

    let narrow = layout(&deep, &[], 520.0);
    assert!(narrow.compact);
    assert!(narrow.w < 426.0 && narrow.w >= 160.0);

    let tiny = layout(&deep, &[], 80.0);
    assert!(tiny.compact);
    assert_eq!(tiny.w, 160.0);
    assert_eq!(tiny.relation_x, 24.0 + 160.0 + 24.0 + 56.0);
}

// SPEC: R7
#[test]
fn construction_order_places_dependents_before_dependencies_and_ties_by_name_then_id() {
    let nodes = [
        node("id:b", "dup", None),
        node("id:a", "dup", None),
        node("svc:db", "alpha-db", None),
        node("svc:api", "zeta-api", None),
    ];
    // `zeta-api` (3) depends on `alpha-db` (2), so `zeta-api` must come before `alpha-db`.
    let links = [link(3, 2, "api->db", None)];
    let l = layout(&nodes, &links, 0.0);
    let ids: Vec<&str> = l.rows.iter().map(|r| nodes[r.node].id.as_str()).collect();
    let api_pos = ids.iter().position(|&id| id == "svc:api").unwrap();
    let db_pos = ids.iter().position(|&id| id == "svc:db").unwrap();
    assert!(
        api_pos < db_pos,
        "dependent must precede dependency: {ids:?}"
    );

    let a_pos = ids.iter().position(|&id| id == "id:a").unwrap();
    let b_pos = ids.iter().position(|&id| id == "id:b").unwrap();
    assert!(a_pos < b_pos, "equal names tie-break by id: {ids:?}");
}

// SPEC: R7
#[test]
fn routes_assign_sides_key_order_and_six_point_geometry() {
    let nodes = [
        node("n0", "a", None),
        node("n1", "b", Some(0)),
        node("n2", "c", Some(0)),
        node("n3", "d", Some(0)),
        node("n4", "e", Some(0)),
        node("n5", "f", Some(0)),
    ];
    // Preorder keeps `n0` above its children: `k1` (1->4) and `k2` (2->3) overlap
    // on Side::Left; `k4` (5->0) points upward so auto-side picks Side::Right.
    let links = [
        link(1, 4, "k1", Some(Side::Left)),
        link(5, 0, "k4", None),
        link(2, 3, "k2", Some(Side::Left)),
    ];
    let l = layout(&nodes, &links, 1000.0);
    assert_rows_non_overlapping(&l);

    let keys: Vec<&str> = l
        .routes
        .iter()
        .map(|r| links[r.link].key.as_str())
        .collect();
    assert_eq!(keys, vec!["k1", "k2", "k4"]);

    let (r_k1, r_k2, r_k4) = (&l.routes[0], &l.routes[1], &l.routes[2]);
    assert_eq!(
        (r_k1.side, r_k2.side, r_k4.side),
        (Side::Left, Side::Left, Side::Right)
    );
    assert_ne!(
        r_k1.points[2].x, r_k2.points[2].x,
        "overlapping intervals must not share the same vertical trunk"
    );
    assert!(r_k1.points[2].x <= l.relation_x - 28.0);
    assert!(r_k4.points[2].x >= l.relation_x + 28.0);
    for r in &l.routes {
        assert_eq!(
            (r.points[0].y, r.points[1].y),
            (r.points[1].y, r.points[2].y)
        );
        assert_eq!(r.points[2].x, r.points[3].x);
        assert_eq!(
            (r.points[3].y, r.points[4].y),
            (r.points[4].y, r.points[5].y)
        );
    }
}

// SPEC: R7
#[test]
fn assign_lanes_reuses_lane_zero_for_disjoint_arcs() {
    let nodes = [
        node("g1", "alpha", None),
        node("a1", "a1", Some(0)),
        node("a2", "a2", Some(0)),
        node("g2", "beta", None),
        node("b1", "b1", Some(3)),
        node("b2", "b2", Some(3)),
    ];
    // Separate parent groups keep (a1->a2) and (b1->b2) strictly disjoint with equal 1-row span.
    let links = [
        link(1, 2, "first", Some(Side::Left)),
        link(4, 5, "second", Some(Side::Left)),
    ];
    let l = layout(&nodes, &links, 1000.0);
    assert_eq!(l.routes.len(), 2);
    assert!(
        (l.routes[0].points[2].x - l.routes[1].points[2].x).abs() < 0.001,
        "disjoint equal-span arcs must reuse lane 0: {} vs {}",
        l.routes[0].points[2].x,
        l.routes[1].points[2].x
    );
}

// SPEC: R7
#[test]
fn narrow_viewport_keeps_minimum_arc_reach_and_skips_unreachable_cyclic_parents() {
    let nodes = [
        node("ok0", "a", None),
        node("ok1", "b", None),
        node("cyc0", "c0", Some(3)),
        node("cyc1", "c1", Some(2)),
    ];
    let links = [link(0, 1, "down", None), link(2, 3, "unreachable", None)];
    let l = layout(&nodes, &links, 120.0);
    assert_eq!(l.rows.len(), 2);
    assert_eq!(l.routes.len(), 1);
    assert_eq!(l.routes[0].side, Side::Left);
    let reach = (l.relation_x - l.routes[0].points[2].x).abs();
    assert!(reach >= 28.0 - 0.001, "arc reach {reach} must stay >= 28.0");
}

// SPEC: R7
#[test]
fn layout_coordinates_are_stable_under_permuted_input_order() {
    let nodes_a = [
        node("g1", "core", None),
        node("s1", "orders", Some(0)),
        node("s2", "billing", Some(0)),
        node("s3", "gateway", None),
    ];
    let links_a = [
        link(3, 1, "gw->orders", None),
        link(1, 2, "orders->billing", None),
    ];
    // Reverse nodes and links with remapped indices: 0->3, 1->2, 2->1, 3->0.
    let nodes_b = [
        node("s3", "gateway", None),
        node("s2", "billing", Some(3)),
        node("s1", "orders", Some(3)),
        node("g1", "core", None),
    ];
    let links_b = [
        link(2, 1, "orders->billing", None),
        link(0, 2, "gw->orders", None),
    ];
    let la = layout(&nodes_a, &links_a, 1100.0);
    let lb = layout(&nodes_b, &links_b, 1100.0);

    let sig_rows = |ns: &[Node], l: &Layout| -> Vec<(String, f32, f32, f32)> {
        l.rows
            .iter()
            .map(|r| (ns[r.node].id.clone(), r.indent, r.x, r.y))
            .collect()
    };
    let sig_routes = |ls: &[Link], l: &Layout| -> Vec<(String, Side, [super::layout::Point; 6])> {
        l.routes
            .iter()
            .map(|r| (ls[r.link].key.clone(), r.side, r.points))
            .collect()
    };
    assert_eq!(sig_rows(&nodes_a, &la), sig_rows(&nodes_b, &lb));
    assert_eq!(sig_routes(&links_a, &la), sig_routes(&links_b, &lb));
    assert_eq!(la.hierarchy, lb.hierarchy);
    assert_eq!(
        (la.width, la.height, la.relation_x),
        (lb.width, lb.height, lb.relation_x)
    );
}
