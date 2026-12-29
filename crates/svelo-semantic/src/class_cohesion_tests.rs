// SPEC: R7
//! Unit tests for LCOM4 class cohesion computation in `class_cohesion.rs`.
use svelo_core::{
    CallAnalysis, CallClass, CallMethod, ClassState, FieldAccess, MethodCall, MethodComplexity,
    SemanticDetails, StateField,
};

use crate::class_cohesion::class_cohesion;

fn make_class(id: &str, kind: &str) -> CallClass {
    CallClass {
        language: Some("java".into()),
        id: id.into(),
        name: id.rsplit('.').next().unwrap_or(id).into(),
        package: "pkg".into(),
        file: format!("src/{id}.java"),
        graph_node: format!("src/{id}.java"),
        line: 1,
        kind: kind.into(),
        is_abstract: Some(false),
        visibility: Some("public".into()),
        supertypes: vec![],
        supertype_sites: None,
        declaration_files: None,
    }
}

fn make_method(
    id: &str,
    class_id: &str,
    name: &str,
    is_static: bool,
    cyclomatic: Option<u32>,
) -> CallMethod {
    CallMethod {
        id: id.into(),
        class_id: class_id.into(),
        name: name.into(),
        signature: format!("{name}()"),
        file: format!("src/{class_id}.java"),
        line: 10,
        end_line: Some(15),
        is_static,
        complexity: cyclomatic.map(|c| MethodComplexity {
            cyclomatic: c,
            max_nesting: 1,
            definition: "ast-decisions-v1".into(),
        }),
    }
}

fn make_call(
    from_class: &str,
    from_method: Option<&str>,
    to_class: Option<&str>,
    to_method: Option<&str>,
    resolution: &str,
) -> MethodCall {
    MethodCall {
        from_class: from_class.into(),
        from_method: from_method.map(str::to_owned),
        to_class: to_class.map(str::to_owned),
        to_method: to_method.map(str::to_owned),
        target_label: to_method.unwrap_or("unknown").into(),
        dispatch: "instance".into(),
        resolution: resolution.into(),
        file: format!("src/{from_class}.java"),
        line: 12,
        column: 4,
        code: String::new(),
    }
}

fn make_field(id: &str, is_static: bool) -> StateField {
    StateField {
        id: id.into(),
        name: id.rsplit('#').next().unwrap_or(id).into(),
        is_static,
        file: "src/C.java".into(),
        line: 3,
    }
}

fn make_analysis(
    classes: Vec<CallClass>,
    methods: Vec<CallMethod>,
    calls: Vec<MethodCall>,
    details: Option<SemanticDetails>,
) -> CallAnalysis {
    CallAnalysis {
        details,
        status: "ready".into(),
        files: classes.len(),
        classes,
        methods,
        calls,
        ..Default::default()
    }
}

#[test]
fn single_component_via_shared_field_and_transitive_internal_call() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("Order", "class")],
        vec![
            make_method("Order#a", "Order", "a", false, Some(2)),
            make_method("Order#b", "Order", "b", false, Some(3)),
            make_method("Order#c", "Order", "c", false, Some(5)),
        ],
        vec![make_call(
            "Order",
            Some("Order#b"),
            Some("Order"),
            Some("Order#c"),
            "project",
        )],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "Order".into(),
                status: "ready".into(),
                fields: vec![make_field("Order#total", false)],
                accesses: vec![
                    FieldAccess {
                        method: "Order#a".into(),
                        field: "Order#total".into(),
                        file: "src/Order.java".into(),
                        line: 11,
                    },
                    FieldAccess {
                        method: "Order#b".into(),
                        field: "Order#total".into(),
                        file: "src/Order.java".into(),
                        line: 21,
                    },
                ],
            }],
            ..Default::default()
        }),
    );

    let res = class_cohesion(&analysis);
    assert_eq!(res.len(), 1);
    let c = &res[0];
    assert_eq!(c.class_id, "Order");
    assert_eq!(c.definition, "lcom4-source/v1");
    assert_eq!(c.status, "ready");
    assert_eq!(c.methods, 3);
    assert_eq!(c.fields, 1);
    assert_eq!(c.lcom4, Some(1));
    assert_eq!(c.groups, vec![vec!["Order#a", "Order#b", "Order#c"]]);
    assert_eq!(c.cyclomatic_sum, Some(10));
}

#[test]
fn disjoint_components_and_isolated_methods_yield_exact_lcom4() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("Zebra", "class"), make_class("Alpha", "class")],
        vec![
            make_method("Zebra#m1", "Zebra", "m1", false, Some(1)),
            make_method("Zebra#m2", "Zebra", "m2", false, Some(2)),
            make_method("Zebra#m3", "Zebra", "m3", false, Some(4)),
            make_method("Zebra#solo", "Zebra", "solo", false, Some(1)),
            make_method("Alpha#only", "Alpha", "only", false, Some(2)),
        ],
        vec![],
        Some(SemanticDetails {
            class_states: vec![
                ClassState {
                    class_id: "Zebra".into(),
                    status: "ready".into(),
                    fields: vec![make_field("Zebra#f1", false), make_field("Zebra#f2", false)],
                    accesses: vec![
                        FieldAccess {
                            method: "Zebra#m1".into(),
                            field: "Zebra#f1".into(),
                            file: "src/Zebra.java".into(),
                            line: 10,
                        },
                        FieldAccess {
                            method: "Zebra#m2".into(),
                            field: "Zebra#f1".into(),
                            file: "src/Zebra.java".into(),
                            line: 20,
                        },
                        FieldAccess {
                            method: "Zebra#m3".into(),
                            field: "Zebra#f2".into(),
                            file: "src/Zebra.java".into(),
                            line: 30,
                        },
                    ],
                },
                ClassState {
                    class_id: "Alpha".into(),
                    status: "ready".into(),
                    fields: vec![],
                    accesses: vec![],
                },
            ],
            ..Default::default()
        }),
    );

    let res = class_cohesion(&analysis);
    assert_eq!(res.len(), 2);
    // Results are sorted by class_id: Alpha first, then Zebra.
    assert_eq!(res[0].class_id, "Alpha");
    assert_eq!(res[0].lcom4, Some(1));
    assert_eq!(res[0].groups, vec![vec!["Alpha#only"]]);

    assert_eq!(res[1].class_id, "Zebra");
    assert_eq!(res[1].status, "ready");
    assert_eq!(res[1].lcom4, Some(3));
    assert_eq!(
        res[1].groups,
        vec![
            vec!["Zebra#m1", "Zebra#m2"],
            vec!["Zebra#m3"],
            vec!["Zebra#solo"],
        ]
    );
    assert_eq!(res[1].cyclomatic_sum, Some(8));
}

#[test]
fn static_fields_do_not_connect_methods_or_count_as_instance_fields() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("Cache", "class")],
        vec![
            make_method("Cache#get", "Cache", "get", false, Some(1)),
            make_method("Cache#put", "Cache", "put", false, Some(1)),
        ],
        vec![],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "Cache".into(),
                status: "ready".into(),
                fields: vec![make_field("Cache#SHARED", true)],
                accesses: vec![
                    FieldAccess {
                        method: "Cache#get".into(),
                        field: "Cache#SHARED".into(),
                        file: "src/Cache.java".into(),
                        line: 10,
                    },
                    FieldAccess {
                        method: "Cache#put".into(),
                        field: "Cache#SHARED".into(),
                        file: "src/Cache.java".into(),
                        line: 20,
                    },
                ],
            }],
            ..Default::default()
        }),
    );

    let res = class_cohesion(&analysis);
    assert_eq!(res[0].fields, 0);
    assert_eq!(res[0].lcom4, Some(2));
    assert_eq!(res[0].groups, vec![vec!["Cache#get"], vec!["Cache#put"]]);
}

#[test]
fn ineligible_methods_and_module_classes_are_excluded() {
    // SPEC: R7
    let mut wrong_def = make_method("Svc#bad_def", "Svc", "bad_def", false, Some(4));
    wrong_def.complexity.as_mut().unwrap().definition = "legacy-v0".into();

    let analysis = make_analysis(
        vec![make_class("mod_ns", "module"), make_class("Svc", "class")],
        vec![
            make_method("Svc#ok", "Svc", "ok", false, Some(3)),
            make_method("Svc#stat", "Svc", "stat", true, Some(2)),
            make_method("Svc#<init>", "Svc", "<init>", false, Some(1)),
            make_method("Svc#.ctor", "Svc", ".ctor", false, Some(1)),
            make_method("Svc#constructor", "Svc", "constructor", false, Some(1)),
            make_method("Svc#ok#local", "Svc", "local", false, Some(1)),
            make_method("Svc#no_body", "Svc", "no_body", false, None),
            wrong_def,
        ],
        vec![],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "Svc".into(),
                status: "ready".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );

    let res = class_cohesion(&analysis);
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].class_id, "Svc");
    assert_eq!(res[0].methods, 1);
    assert_eq!(res[0].lcom4, Some(1));
    assert_eq!(res[0].groups, vec![vec!["Svc#ok"]]);
    assert_eq!(res[0].cyclomatic_sum, Some(3));
}

#[test]
fn empty_or_ineligible_only_class_is_not_applicable() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("Dto", "class")],
        vec![make_method("Dto#<init>", "Dto", "<init>", false, Some(1))],
        vec![],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "Dto".into(),
                status: "ready".into(),
                fields: vec![make_field("Dto#id", false)],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );

    let res = class_cohesion(&analysis);
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].status, "not_applicable");
    assert_eq!(res[0].methods, 0);
    assert_eq!(res[0].fields, 1);
    assert_eq!(res[0].lcom4, None);
    assert!(res[0].groups.is_empty());
    assert_eq!(res[0].cyclomatic_sum, None);
}

#[test]
fn missing_wrong_definition_or_duplicate_class_state_is_unavailable() {
    // SPEC: R7
    let base_methods = || vec![make_method("A#m", "A", "m", false, Some(2))];

    let no_details = make_analysis(vec![make_class("A", "class")], base_methods(), vec![], None);
    let r1 = class_cohesion(&no_details);
    assert_eq!(r1[0].status, "unavailable");
    assert_eq!(r1[0].lcom4, None);
    assert_eq!(r1[0].cyclomatic_sum, Some(2));

    let wrong_def = make_analysis(
        vec![make_class("A", "class")],
        base_methods(),
        vec![],
        Some(SemanticDetails {
            definition: "other-v0".into(),
            class_states: vec![ClassState {
                class_id: "A".into(),
                status: "ready".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );
    assert_eq!(class_cohesion(&wrong_def)[0].status, "unavailable");

    let dup_state = make_analysis(
        vec![make_class("A", "class")],
        base_methods(),
        vec![],
        Some(SemanticDetails {
            class_states: vec![
                ClassState {
                    class_id: "A".into(),
                    status: "ready".into(),
                    fields: vec![],
                    accesses: vec![],
                },
                ClassState {
                    class_id: "A".into(),
                    status: "ready".into(),
                    fields: vec![],
                    accesses: vec![],
                },
            ],
            ..Default::default()
        }),
    );
    let r3 = class_cohesion(&dup_state);
    assert_eq!(r3[0].status, "unavailable");
    assert_eq!(r3[0].lcom4, None);
}

#[test]
fn partial_status_on_state_status_or_incomplete_enumeration() {
    // SPEC: R7
    let partial_state = make_analysis(
        vec![make_class("P", "class")],
        vec![make_method("P#m", "P", "m", false, Some(1))],
        vec![],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "P".into(),
                status: "partial".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );
    let r1 = class_cohesion(&partial_state);
    assert_eq!(r1[0].status, "partial");
    assert_eq!(r1[0].lcom4, None);
    assert_eq!(r1[0].groups, vec![vec!["P#m"]]);

    let incomplete_enum = make_analysis(
        vec![make_class("P", "class")],
        vec![make_method("P#m", "P", "m", false, Some(1))],
        vec![],
        Some(SemanticDetails {
            enumeration_complete: Some(false),
            class_states: vec![ClassState {
                class_id: "P".into(),
                status: "ready".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );
    let r2 = class_cohesion(&incomplete_enum);
    assert_eq!(r2[0].status, "partial");
    assert_eq!(r2[0].lcom4, None);
}

#[test]
fn partial_status_on_unresolved_call_from_eligible_method_only() {
    // SPEC: R7
    let ready_state = || {
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "C".into(),
                status: "ready".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        })
    };

    // Unresolved call from an ineligible static method does NOT degrade status.
    let from_static = make_analysis(
        vec![make_class("C", "class")],
        vec![
            make_method("C#run", "C", "run", false, Some(1)),
            make_method("C#helper", "C", "helper", true, Some(1)),
        ],
        vec![make_call("C", Some("C#helper"), None, None, "unresolved")],
        ready_state(),
    );
    let r_static = class_cohesion(&from_static);
    assert_eq!(r_static[0].status, "ready");
    assert_eq!(r_static[0].lcom4, Some(1));

    // Unresolved call from an eligible instance method DOES mark status partial.
    let from_inst = make_analysis(
        vec![make_class("C", "class")],
        vec![make_method("C#run", "C", "run", false, Some(1))],
        vec![make_call("C", Some("C#run"), None, None, "unresolved")],
        ready_state(),
    );
    let r_inst = class_cohesion(&from_inst);
    assert_eq!(r_inst[0].status, "partial");
    assert_eq!(r_inst[0].lcom4, None);
}

#[test]
fn partial_status_on_duplicate_eligible_method_ids() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("Dup", "class")],
        vec![
            make_method("Dup#same", "Dup", "same", false, Some(2)),
            make_method("Dup#same", "Dup", "same", false, Some(3)),
        ],
        vec![],
        Some(SemanticDetails {
            class_states: vec![ClassState {
                class_id: "Dup".into(),
                status: "ready".into(),
                fields: vec![],
                accesses: vec![],
            }],
            ..Default::default()
        }),
    );
    let res = class_cohesion(&analysis);
    assert_eq!(res[0].status, "partial");
    assert_eq!(res[0].methods, 2);
    assert_eq!(res[0].lcom4, None);
    assert_eq!(res[0].cyclomatic_sum, Some(5));
}

#[test]
fn external_and_cross_class_calls_do_not_merge_or_degrade_status() {
    // SPEC: R7
    let analysis = make_analysis(
        vec![make_class("A", "class"), make_class("B", "class")],
        vec![
            make_method("A#m1", "A", "m1", false, Some(1)),
            make_method("A#m2", "A", "m2", false, Some(1)),
            make_method("B#x", "B", "x", false, Some(1)),
        ],
        vec![
            make_call("A", Some("A#m1"), Some("B"), Some("B#x"), "project"),
            make_call(
                "A",
                Some("A#m2"),
                Some("java.lang.String"),
                Some("len"),
                "external",
            ),
        ],
        Some(SemanticDetails {
            class_states: vec![
                ClassState {
                    class_id: "A".into(),
                    status: "ready".into(),
                    fields: vec![],
                    accesses: vec![],
                },
                ClassState {
                    class_id: "B".into(),
                    status: "ready".into(),
                    fields: vec![],
                    accesses: vec![],
                },
            ],
            ..Default::default()
        }),
    );
    let res = class_cohesion(&analysis);
    assert_eq!(res[0].class_id, "A");
    assert_eq!(res[0].status, "ready");
    assert_eq!(res[0].lcom4, Some(2));
    assert_eq!(res[0].groups, vec![vec!["A#m1"], vec!["A#m2"]]);
}
