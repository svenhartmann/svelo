use svelo_store::{
    RichCallEdge, RichDbTableNode, RichFileNode, RichGraphPayload, RichMethodNode,
    RichServiceCallEdge, RichServiceNode, RichTableAccessEdge, RichTypeNode, sanitize_query,
};

#[cfg(feature = "db")]
use serde_json::Value as JsonValue;
#[cfg(feature = "db")]
use std::collections::BTreeMap;
#[cfg(feature = "db")]
use svelo_core::{
    Edge, Graph, ModuleMetrics, Node, NodeId, NodeKind, Ref, Report, Status, Summary,
};
#[cfg(feature = "db")]
use svelo_store::{LadybugStore, SnapshotRecord};

fn sample_files() -> Vec<RichFileNode> {
    vec![
        RichFileNode {
            path: "src/orders/OrderService.java".into(),
            lang: "java".into(),
            loc: Some(180),
            churn: Some(14),
            contributors: Some(3),
            bus_factor_50: Some(1),
            active_days: Some(45),
        },
        RichFileNode {
            path: "src/orders/Unmeasured.java".into(),
            lang: "java".into(),
            loc: Some(25),
            ..RichFileNode::default()
        },
    ]
}

fn sample_types() -> Vec<RichTypeNode> {
    let mk = |id: &str, name: &str, kind: &str, abs: bool, dit: i64| RichTypeNode {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        package: "orders".into(),
        file: "src/orders/OrderService.java".into(),
        is_abstract: Some(abs),
        visibility: Some("public".into()),
        cbo: Some(2),
        rfc: Some(4),
        dit: Some(dit),
        noc: Some(1),
        wmc: Some(5),
        lcom4: Some(1),
    };
    vec![
        mk("type:BaseService", "BaseService", "class", true, 0),
        mk("type:OrderService", "OrderService", "class", false, 1),
        RichTypeNode {
            id: "type:VipOrderService".into(),
            name: "VipOrderService".into(),
            kind: "class".into(),
            package: "orders".into(),
            file: "src/orders/OrderService.java".into(),
            dit: Some(2),
            ..RichTypeNode::default()
        },
        mk("type:OrderPort", "OrderPort", "interface", true, 0),
    ]
}

fn sample_methods() -> Vec<RichMethodNode> {
    vec![
        RichMethodNode {
            id: "m:handle".into(),
            class_id: "type:OrderService".into(),
            name: "handle".into(),
            signature: "handle(Order)".into(),
            file: "src/orders/OrderService.java".into(),
            line: 20,
            cyclomatic: Some(3),
            cognitive: Some(5),
            loop_depth: Some(1),
            transitive_loop_depth: Some(2),
        },
        RichMethodNode {
            id: "m:process".into(),
            class_id: "type:OrderService".into(),
            name: "process".into(),
            signature: "process(Item)".into(),
            file: "src/orders/OrderService.java".into(),
            line: 38,
            cyclomatic: Some(2),
            cognitive: Some(3),
            loop_depth: Some(1),
            transitive_loop_depth: Some(2),
        },
        RichMethodNode {
            id: "m:persist".into(),
            class_id: "type:OrderService".into(),
            name: "persist".into(),
            signature: "persist(Item)".into(),
            file: "src/orders/OrderService.java".into(),
            line: 52,
            transitive_loop_depth: Some(2),
            ..RichMethodNode::default()
        },
    ]
}

fn sample_edges(payload: &mut RichGraphPayload) {
    payload.declares_type = vec![
        (
            "src/orders/OrderService.java".into(),
            "type:OrderService".into(),
        ),
        ("src/orders/OrderService.java".into(), "type:missing".into()),
    ];
    payload.declares_method = vec![
        ("type:OrderService".into(), "m:handle".into()),
        ("type:OrderService".into(), "m:missing".into()),
    ];
    payload.extends = vec![
        ("type:VipOrderService".into(), "type:OrderService".into()),
        ("type:OrderService".into(), "type:BaseService".into()),
        ("type:OrderService".into(), "type:ExternalBase".into()),
    ];
    payload.implements = vec![
        ("type:OrderService".into(), "type:OrderPort".into()),
        ("type:OrderService".into(), "type:ExternalPort".into()),
    ];
    payload.calls = vec![
        RichCallEdge {
            from_method: "m:handle".into(),
            to_method: "m:process".into(),
            dispatch: "direct".into(),
            file: "src/orders/OrderService.java".into(),
            line: 24,
            in_loop_depth: 1,
        },
        RichCallEdge {
            from_method: "m:process".into(),
            to_method: "m:persist".into(),
            dispatch: "virtual".into(),
            file: "src/orders/OrderService.java".into(),
            line: 42,
            in_loop_depth: 2,
        },
        RichCallEdge {
            from_method: "m:persist".into(),
            to_method: "m:external_sql".into(),
            dispatch: "direct".into(),
            file: "src/orders/OrderService.java".into(),
            line: 55,
            in_loop_depth: 2,
        },
    ];
}

fn sample_rich_payload() -> RichGraphPayload {
    let mut payload = RichGraphPayload {
        files: sample_files(),
        types: sample_types(),
        methods: sample_methods(),
        services: vec![
            RichServiceNode {
                name: "orders".into(),
                kind: "http".into(),
                runtime: Some("java".into()),
            },
            RichServiceNode {
                name: "billing".into(),
                kind: "grpc".into(),
                runtime: None,
            },
        ],
        db_tables: vec![RichDbTableNode {
            id: "orders:public.orders".into(),
            service: "orders".into(),
            schema: Some("public".into()),
            name: "orders".into(),
        }],
        calls_service: vec![
            RichServiceCallEdge {
                from_service: "orders".into(),
                to_service: "orders".into(),
                kind: "http".into(),
                self_call: true,
            },
            RichServiceCallEdge {
                from_service: "orders".into(),
                to_service: "billing".into(),
                kind: "grpc".into(),
                self_call: false,
            },
            RichServiceCallEdge {
                from_service: "orders".into(),
                to_service: "missing_svc".into(),
                kind: "http".into(),
                self_call: false,
            },
        ],
        accesses_table: vec![
            RichTableAccessEdge {
                service: "orders".into(),
                table_id: "orders:public.orders".into(),
                mode: "read_write".into(),
            },
            RichTableAccessEdge {
                service: "orders".into(),
                table_id: "orders:missing".into(),
                mode: "read".into(),
            },
        ],
        ..RichGraphPayload::default()
    };
    sample_edges(&mut payload);
    payload
}

#[cfg(feature = "db")]
fn sample_base_graph() -> Graph {
    Graph {
        schema_version: 1,
        root: "/repo".into(),
        nodes: vec![
            Node {
                id: NodeId(0),
                name: "orders".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
            Node {
                id: NodeId(1),
                name: "billing".into(),
                kind: NodeKind::Module,
                parent: None,
                lang: None,
            },
        ],
        edges: vec![Edge {
            from: NodeId(0),
            to: NodeId(1),
            refs: vec![Ref {
                file: "src/orders/OrderService.java".into(),
                line: 10,
                raw: "import billing;".into(),
            }],
            count: Some(1),
        }],
        semantic: None,
        review_kpis: None,
    }
}

#[cfg(feature = "db")]
fn sample_base_report() -> Report {
    Report {
        schema_version: 1,
        summary: Summary {
            nodes: 2,
            edges: 1,
            sccs: 0,
            largest_scc: 0,
            layer_violations: 0,
            status: Status::Pass,
            ccd: 1,
            acd: 0.5,
            nccd: 0.5,
        },
        config: BTreeMap::new(),
        findings: Vec::new(),
        metrics: [(
            "orders".to_string(),
            ModuleMetrics {
                fan_in: 0,
                fan_out: 1,
                instability: 1.0,
                in_cycle: false,
            },
        )]
        .into_iter()
        .collect(),
        semantic: None,
        review_kpis: None,
    }
}

#[cfg(feature = "db")]
fn sample_snapshot() -> SnapshotRecord {
    SnapshotRecord {
        id: "1730000000-abc1234".into(),
        taken_at: 1_730_000_000,
        git_sha: "abc1234".into(),
        tag: Some("v1".into()),
        cycles: 0,
        largest_scc: 0,
        acd: 0.5,
        edges: 1,
        cycle_hashes: String::new(),
    }
}

#[test]
fn rich_graph_payload_default_and_serde_round_trip() {
    let empty = RichGraphPayload::default();
    assert!(empty.files.is_empty());
    assert!(empty.types.is_empty());
    assert!(empty.methods.is_empty());
    assert!(empty.services.is_empty());
    assert!(empty.db_tables.is_empty());
    assert!(empty.calls.is_empty());

    let payload = sample_rich_payload();
    let encoded = serde_json::to_string(&payload).expect("serialize rich payload");
    let decoded: RichGraphPayload =
        serde_json::from_str(&encoded).expect("deserialize rich payload");
    assert_eq!(decoded, payload);
}

#[test]
fn rich_graph_cypher_queries_pass_read_only_guard() {
    let queries = [
        "MATCH (a:type)-[:extends*1..4]->(b:type) RETURN a.name, b.name",
        "MATCH (a:type)-[:EXTENDS*1..4]->(b:type) RETURN a.name, b.name",
        "MATCH (a:type)-[:implements]->(b:type) RETURN a.name, b.name",
        "MATCH (a:method)-[:calls*1..4]->(b:method) RETURN a.name, b.name",
        "MATCH (a:service)-[r:calls_service]->(b:service) WHERE r.self_call = true RETURN a.name, b.name",
        "MATCH (s:service)-[r:accesses_table]->(t:db_table) RETURN s.name, t.name, r.mode",
        "MATCH (f:file) RETURN f.path, f.churn, f.bus_factor_50, f.active_days",
        "MATCH (f:file)-[:declares_type]->(t:type)-[:declares_method]->(m:method) RETURN f.path, t.name, m.name",
    ];
    for query in queries {
        sanitize_query(query, 100)
            .unwrap_or_else(|err| panic!("query must pass read-only guard: {query} ({err})"));
    }
}

#[cfg(feature = "db")]
#[test]
fn sync_rich_populates_all_layers_idempotently_and_preserves_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = LadybugStore::open(dir.path().join("graph.db")).expect("open");
    let (graph, report) = (sample_base_graph(), sample_base_report());
    let mut payload = sample_rich_payload();
    payload.files.push(payload.files[0].clone());
    payload.calls.push(payload.calls[0].clone());

    store.record_snapshot(&sample_snapshot()).expect("snapshot");
    store
        .sync_rich(&graph, &report, &payload)
        .expect("first sync_rich");

    let expected = [
        ("MATCH (n:file) RETURN count(n)", 2),
        ("MATCH (n:type) RETURN count(n)", 4),
        ("MATCH (n:method) RETURN count(n)", 3),
        ("MATCH (n:service) RETURN count(n)", 2),
        ("MATCH (n:db_table) RETURN count(n)", 1),
        ("MATCH ()-[r:declares_type]->() RETURN count(r)", 1),
        ("MATCH ()-[r:declares_method]->() RETURN count(r)", 1),
        ("MATCH ()-[r:extends]->() RETURN count(r)", 2),
        ("MATCH ()-[r:implements]->() RETURN count(r)", 1),
        ("MATCH ()-[r:calls]->() RETURN count(r)", 2),
        ("MATCH ()-[r:calls_service]->() RETURN count(r)", 2),
        ("MATCH ()-[r:accesses_table]->() RETURN count(r)", 1),
    ];
    for (query, count) in expected {
        let rows = store.query(query, 100).expect(query).rows;
        assert_eq!(rows, vec![vec![JsonValue::from(count)]], "{query}");
    }

    store
        .sync_rich(&graph, &report, &RichGraphPayload::default())
        .expect("second sync_rich");
    for (query, count) in [
        ("MATCH (n:file) RETURN count(n)", 0),
        ("MATCH (n:type) RETURN count(n)", 0),
        ("MATCH (n:method) RETURN count(n)", 0),
        ("MATCH (s:snapshot) RETURN count(s)", 1),
    ] {
        let rows = store.query(query, 100).expect(query).rows;
        assert_eq!(rows, vec![vec![JsonValue::from(count)]], "{query}");
    }
}

#[cfg(feature = "db")]
#[test]
fn sync_rich_upgrades_preexisting_base_only_database_without_touching_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy.db");
    {
        let db = lbug::Database::new(&db_path, lbug::SystemConfig::default()).expect("raw db");
        let conn = lbug::Connection::new(&db).expect("raw conn");
        for ddl in [
            "CREATE NODE TABLE module(name STRING PRIMARY KEY, lang STRING, layer STRING, fan_in INT64, fan_out INT64, instability DOUBLE, in_cycle BOOLEAN);",
            "CREATE REL TABLE depends_on(FROM module TO module, ref_count INT64, cyclic BOOLEAN);",
            "CREATE NODE TABLE finding(id STRING PRIMARY KEY, kind STRING, severity STRING, detail STRING);",
            "CREATE REL TABLE involves(FROM finding TO module);",
            "CREATE NODE TABLE snapshot(id STRING PRIMARY KEY, taken_at INT64, git_sha STRING, tag STRING, cycles INT64, largest_scc INT64, acd DOUBLE, edges INT64, cycle_hashes STRING);",
            "CREATE (s:snapshot {id: 'legacy-1', taken_at: 1700000000, git_sha: 'deadbeef', tag: 'pre', cycles: 1, largest_scc: 2, acd: 1.0, edges: 3, cycle_hashes: ''});",
        ] {
            conn.query(ddl).expect(ddl);
        }
    }

    let mut store = LadybugStore::open(&db_path).expect("upgrade open");
    store
        .sync_rich(
            &sample_base_graph(),
            &sample_base_report(),
            &sample_rich_payload(),
        )
        .expect("sync_rich on upgraded db");

    let snaps = store
        .query("MATCH (s:snapshot) RETURN s.id, s.git_sha;", 10)
        .expect("snapshot query");
    assert_eq!(
        snaps.rows,
        vec![vec![
            JsonValue::from("legacy-1"),
            JsonValue::from("deadbeef")
        ]]
    );
    let types = store
        .query("MATCH (t:type) RETURN count(t);", 10)
        .expect("type query");
    assert_eq!(types.rows, vec![vec![JsonValue::from(4)]]);
}

#[cfg(feature = "db")]
#[test]
fn rich_graph_code_traversals_return_expected_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = LadybugStore::open(dir.path().join("graph.db")).expect("open");
    store
        .sync_rich(
            &sample_base_graph(),
            &sample_base_report(),
            &sample_rich_payload(),
        )
        .expect("sync_rich");

    let ext = store
        .query(
            "MATCH (sub:type {name: 'VipOrderService'})-[:extends*1..4]->(base:type) \
             RETURN base.name ORDER BY base.name;",
            10,
        )
        .expect("extends traversal");
    assert_eq!(
        ext.rows,
        vec![
            vec![JsonValue::from("BaseService")],
            vec![JsonValue::from("OrderService")],
        ]
    );

    let imp = store
        .query(
            "MATCH (t:type)-[:implements]->(i:type) RETURN t.name, i.name;",
            10,
        )
        .expect("implements traversal");
    assert_eq!(
        imp.rows,
        vec![vec![
            JsonValue::from("OrderService"),
            JsonValue::from("OrderPort")
        ]]
    );

    let declared = store
        .query(
            "MATCH (f:file)-[:declares_type]->(t:type)-[:declares_method]->(m:method) \
             RETURN f.path, t.name, m.name;",
            10,
        )
        .expect("declares traversal");
    assert_eq!(
        declared.rows,
        vec![vec![
            JsonValue::from("src/orders/OrderService.java"),
            JsonValue::from("OrderService"),
            JsonValue::from("handle"),
        ]]
    );

    let calls = store
        .query(
            "MATCH (a:method {name: 'handle'})-[:calls*1..4]->(b:method) \
             RETURN b.name, b.transitive_loop_depth ORDER BY b.name;",
            10,
        )
        .expect("calls traversal");
    assert_eq!(
        calls.rows,
        vec![
            vec![JsonValue::from("persist"), JsonValue::from(2)],
            vec![JsonValue::from("process"), JsonValue::from(2)],
        ]
    );
}

#[cfg(feature = "db")]
#[test]
fn rich_graph_service_table_and_file_queries_return_expected_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = LadybugStore::open(dir.path().join("graph.db")).expect("open");
    store
        .sync_rich(
            &sample_base_graph(),
            &sample_base_report(),
            &sample_rich_payload(),
        )
        .expect("sync_rich");

    let self_calls = store
        .query(
            "MATCH (a:service)-[r:calls_service]->(b:service) WHERE r.self_call = true \
             RETURN a.name, b.name, r.kind;",
            10,
        )
        .expect("self_call query");
    assert_eq!(
        self_calls.rows,
        vec![vec![
            JsonValue::from("orders"),
            JsonValue::from("orders"),
            JsonValue::from("http"),
        ]]
    );

    let tables = store
        .query(
            "MATCH (s:service)-[r:accesses_table]->(t:db_table) \
             RETURN s.name, t.schema, t.name, r.mode;",
            10,
        )
        .expect("table access query");
    assert_eq!(
        tables.rows,
        vec![vec![
            JsonValue::from("orders"),
            JsonValue::from("public"),
            JsonValue::from("orders"),
            JsonValue::from("read_write"),
        ]]
    );

    let files = store
        .query(
            "MATCH (f:file) RETURN f.path, f.churn, f.bus_factor_50, f.active_days \
             ORDER BY f.path;",
            10,
        )
        .expect("file metrics query");
    assert_eq!(
        files.rows,
        vec![
            vec![
                JsonValue::from("src/orders/OrderService.java"),
                JsonValue::from(14),
                JsonValue::from(1),
                JsonValue::from(45),
            ],
            vec![
                JsonValue::from("src/orders/Unmeasured.java"),
                JsonValue::Null,
                JsonValue::Null,
                JsonValue::Null,
            ],
        ]
    );
}

#[cfg(feature = "db")]
#[test]
fn plain_sync_remains_unchanged_and_failed_sync_rich_rolls_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = LadybugStore::open(dir.path().join("graph.db")).expect("open");
    let (graph, report) = (sample_base_graph(), sample_base_report());

    store.sync(&graph, &report).expect("plain sync");
    let mods = store
        .query("MATCH (m:module) RETURN m.name ORDER BY m.name;", 10)
        .expect("modules");
    assert_eq!(
        mods.rows,
        vec![
            vec![JsonValue::from("billing")],
            vec![JsonValue::from("orders")]
        ]
    );

    store
        .sync_rich(&graph, &report, &sample_rich_payload())
        .expect("initial sync_rich");

    let mut broken = graph.clone();
    broken.edges.push(Edge {
        from: NodeId(0),
        to: NodeId(999),
        refs: Vec::new(),
        count: Some(1),
    });
    assert!(
        store
            .sync_rich(&broken, &report, &RichGraphPayload::default())
            .is_err()
    );
    let types = store
        .query("MATCH (t:type) RETURN count(t);", 10)
        .expect("rollback preserves rich rows");
    assert_eq!(types.rows, vec![vec![JsonValue::from(4)]]);
}
