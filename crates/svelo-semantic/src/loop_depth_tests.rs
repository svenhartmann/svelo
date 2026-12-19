use std::collections::HashSet;

use svelo_core::{
    CallAnalysis, CallAnalyzer, CallClass, CallLoopSite, CallMethod, MethodCall, MethodLoopDepth,
    SemanticDetails,
};

use crate::loop_depth::analyze_loop_depth;

struct GraphBuilder {
    lang: String,
    status: String,
    analyzers: Vec<CallAnalyzer>,
    classes: Vec<CallClass>,
    methods: Vec<CallMethod>,
    calls: Vec<MethodCall>,
    method_loops: Vec<MethodLoopDepth>,
    call_loops: Vec<CallLoopSite>,
    seen_classes: HashSet<String>,
}

impl GraphBuilder {
    fn new(lang: &str, status: &str) -> Self {
        Self {
            lang: lang.into(),
            status: status.into(),
            analyzers: vec![CallAnalyzer {
                language: lang.into(),
                backend: "test".into(),
                status: status.into(),
                files: 1,
                version: None,
                project: None,
                diagnostics: vec![],
            }],
            classes: vec![],
            methods: vec![],
            calls: vec![],
            method_loops: vec![],
            call_loops: vec![],
            seen_classes: HashSet::new(),
        }
    }

    fn ensure_class(&mut self, class_id: &str, file: &str, lang: &str) {
        if !self.seen_classes.insert(class_id.to_owned()) {
            return;
        }
        self.classes.push(CallClass {
            language: Some(lang.into()),
            id: class_id.into(),
            name: class_id.into(),
            package: String::new(),
            file: file.into(),
            graph_node: file.into(),
            line: 1,
            kind: "class".into(),
            is_abstract: None,
            visibility: Some("public".into()),
            supertypes: vec![],
            supertype_sites: None,
            declaration_files: None,
        });
    }

    fn add_method(&mut self, id: &str, file: &str, line: u32, local_depth: u32) {
        let lang = self.lang.clone();
        self.add_method_for_lang(&lang, id, file, line, Some(local_depth));
    }

    fn add_method_for_lang(
        &mut self,
        lang: &str,
        id: &str,
        file: &str,
        line: u32,
        local_depth: Option<u32>,
    ) {
        let name = id.rsplit(['#', ':']).next().unwrap_or(id);
        let class_id = format!("{lang}:App");
        self.ensure_class(&class_id, file, lang);
        self.methods.push(CallMethod {
            id: id.into(),
            class_id,
            name: name.into(),
            signature: format!("{name}()"),
            file: file.into(),
            line,
            end_line: Some(line + 5),
            is_static: false,
            complexity: None,
        });
        if let Some(max_loop_depth) = local_depth {
            self.method_loops.push(MethodLoopDepth {
                method_id: id.into(),
                max_loop_depth,
            });
        }
    }

    fn add_call(&mut self, from: &str, to: &str, file: &str, line: u32, loop_depth: u32) {
        let class_id = format!("{}:App", self.lang);
        self.calls.push(MethodCall {
            from_class: class_id.clone(),
            from_method: Some(from.into()),
            to_class: Some(class_id),
            to_method: Some(to.into()),
            target_label: to.into(),
            dispatch: "instance".into(),
            resolution: "project".into(),
            file: file.into(),
            line,
            column: 4,
            code: format!("{to}()"),
        });
        if loop_depth > 0 {
            self.call_loops.push(CallLoopSite {
                from_method: from.into(),
                to_method: Some(to.into()),
                file: file.into(),
                line,
                loop_depth,
            });
        }
    }

    fn build(self) -> CallAnalysis {
        CallAnalysis {
            details: Some(SemanticDetails {
                method_loops: self.method_loops,
                call_loops: self.call_loops,
                ..Default::default()
            }),
            status: self.status,
            java_release: 0,
            analyzers: self.analyzers,
            files: 1,
            classes: self.classes,
            methods: self.methods,
            calls: self.calls,
            diagnostics: vec![],
        }
    }
}

#[test]
fn cross_method_nested_loop_propagates_depth_chain_and_hotspots() {
    let mut b = GraphBuilder::new("java", "ready");
    b.add_method("App#entry", "App.java", 1, 0);
    b.add_method("App#outer", "App.java", 10, 1);
    b.add_method("App#mid", "App.java", 20, 1);
    b.add_method("App#inner", "App.java", 30, 1);
    b.add_method("App#flat", "App.java", 40, 1);
    b.add_call("App#entry", "App#outer", "App.java", 4, 0);
    b.add_call("App#outer", "App#mid", "App.java", 12, 1);
    b.add_call("App#mid", "App#inner", "App.java", 22, 1);

    let report = analyze_loop_depth(&b.build());
    let by_id = |id: &str| {
        report
            .methods
            .iter()
            .find(|m| m.method_id == id)
            .unwrap_or_else(|| panic!("missing method {id}"))
    };

    assert_eq!(by_id("App#inner").transitive_loop_depth, 1);
    assert!(by_id("App#inner").call_chain.is_empty());

    let mid = by_id("App#mid");
    assert_eq!((mid.local_loop_depth, mid.transitive_loop_depth), (1, 2));
    assert_eq!(mid.call_chain.len(), 1);
    assert_eq!(
        (
            mid.call_chain[0].from_method.as_str(),
            mid.call_chain[0].to_method.as_str(),
            mid.call_chain[0].line,
            mid.call_chain[0].loop_depth,
        ),
        ("App#mid", "App#inner", 22, 1)
    );

    let outer = by_id("App#outer");
    assert_eq!(outer.transitive_loop_depth, 3);
    assert_eq!(outer.call_chain.len(), 2);

    let entry = by_id("App#entry");
    assert_eq!(
        (entry.local_loop_depth, entry.transitive_loop_depth),
        (0, 3)
    );
    assert_eq!(entry.call_chain.len(), 3);
    assert_eq!(entry.call_chain[0].line, 4);
    assert_eq!(entry.call_chain[0].loop_depth, 0);

    let hotspot_ids: Vec<&str> = report
        .nested_loop_hotspots
        .iter()
        .map(|m| m.method_id.as_str())
        .collect();
    assert_eq!(hotspot_ids, vec!["App#outer", "App#entry", "App#mid"]);
}

#[test]
fn recursive_loop_cycles_terminate_and_mark_members() {
    let mut b = GraphBuilder::new("go", "ready");
    b.add_method("go:self_rec", "rec.go", 1, 1);
    b.add_call("go:self_rec", "go:self_rec", "rec.go", 3, 1);

    b.add_method("go:cyc_a", "rec.go", 10, 1);
    b.add_method("go:cyc_b", "rec.go", 20, 0);
    b.add_method("go:cyc_c", "rec.go", 30, 0);
    b.add_call("go:cyc_a", "go:cyc_b", "rec.go", 12, 1);
    b.add_call("go:cyc_b", "go:cyc_c", "rec.go", 22, 0);
    b.add_call("go:cyc_c", "go:cyc_a", "rec.go", 32, 0);

    b.add_method("go:pure_a", "rec.go", 40, 0);
    b.add_method("go:pure_b", "rec.go", 50, 0);
    b.add_method("go:nested", "rec.go", 60, 2);
    b.add_call("go:pure_a", "go:pure_b", "rec.go", 42, 0);
    b.add_call("go:pure_b", "go:pure_a", "rec.go", 52, 0);
    b.add_call("go:pure_b", "go:nested", "rec.go", 53, 0);

    let report = analyze_loop_depth(&b.build());
    let by_id = |id: &str| report.methods.iter().find(|m| m.method_id == id).unwrap();

    let self_rec = by_id("go:self_rec");
    assert!(self_rec.in_recursive_loop_cycle);
    assert!(self_rec.transitive_loop_depth >= 2);
    assert!(!self_rec.call_chain.is_empty());

    for id in ["go:cyc_a", "go:cyc_b", "go:cyc_c"] {
        let m = by_id(id);
        assert!(m.in_recursive_loop_cycle, "{id} should be marked cyclic");
        assert!(m.transitive_loop_depth >= 2, "{id} depth too low: {m:?}");
    }

    for id in ["go:pure_a", "go:pure_b"] {
        let m = by_id(id);
        assert!(!m.in_recursive_loop_cycle, "{id} has no loop inside cycle");
        assert_eq!(m.transitive_loop_depth, 2);
    }
}

#[test]
fn tie_breaking_is_deterministic_across_edge_orderings() {
    let build = |reverse: bool| {
        let mut b = GraphBuilder::new("rust", "ready");
        b.add_method("rust:root", "lib.rs", 1, 1);
        b.add_method("rust:alpha", "lib.rs", 10, 1);
        b.add_method("rust:beta", "lib.rs", 20, 1);
        if reverse {
            b.add_call("rust:root", "rust:beta", "lib.rs", 4, 1);
            b.add_call("rust:root", "rust:alpha", "lib.rs", 5, 1);
        } else {
            b.add_call("rust:root", "rust:alpha", "lib.rs", 5, 1);
            b.add_call("rust:root", "rust:beta", "lib.rs", 4, 1);
        }
        analyze_loop_depth(&b.build())
    };
    let r1 = build(false);
    let r2 = build(true);
    assert_eq!(r1, r2);
    let root = r1
        .methods
        .iter()
        .find(|m| m.method_id == "rust:root")
        .unwrap();
    assert_eq!(root.call_chain[0].to_method, "rust:alpha");
}

#[test]
fn uninstrumented_and_legacy_languages_report_unmeasured_without_fake_zeros() {
    let mut b = GraphBuilder::new("java", "ready");
    b.analyzers.push(CallAnalyzer {
        language: "php".into(),
        backend: "php-tokens".into(),
        status: "partial".into(),
        files: 1,
        version: None,
        project: None,
        diagnostics: vec![],
    });
    b.analyzers.push(CallAnalyzer {
        language: "kotlin".into(),
        backend: "kotlin-tokens".into(),
        status: "partial".into(),
        files: 1,
        version: None,
        project: None,
        diagnostics: vec![],
    });
    b.add_method("App#ok", "App.java", 1, 0);
    b.add_method_for_lang("php", "php:legacy", "legacy.php", 1, None);
    b.add_method_for_lang("kotlin", "kotlin:run", "Run.kt", 1, None);

    let report = analyze_loop_depth(&b.build());
    assert_eq!(report.methods.len(), 1);
    assert_eq!(report.methods[0].method_id, "App#ok");

    let cov = |lang: &str| {
        report
            .language_coverage
            .iter()
            .find(|c| c.language == lang)
            .unwrap_or_else(|| panic!("missing coverage for {lang}"))
    };
    assert_eq!(cov("java").status, "ready");
    assert!(cov("java").measured);
    assert_eq!(cov("java").methods_analyzed, 1);
    for unmeasured in ["php", "kotlin"] {
        assert_eq!(cov(unmeasured).status, "unmeasured");
        assert!(!cov(unmeasured).measured);
        assert_eq!(cov(unmeasured).methods_analyzed, 0);
    }

    let mut legacy = GraphBuilder::new("java", "ready");
    legacy.add_method_for_lang("java", "App#legacy", "App.java", 1, None);
    let mut legacy_calls = legacy.build();
    legacy_calls.details = None;
    let legacy_report = analyze_loop_depth(&legacy_calls);
    assert!(legacy_report.methods.is_empty());
    assert_eq!(legacy_report.language_coverage[0].status, "unmeasured");
    assert!(!legacy_report.language_coverage[0].measured);
}

#[test]
fn no_loop_methods_and_large_graph_terminate_cleanly() {
    let mut b = GraphBuilder::new("typescript", "ready");
    for i in 0..400u32 {
        b.add_method(&format!("ts:f{i}"), "chain.ts", i * 10 + 1, 0);
        if i > 0 {
            b.add_call(
                &format!("ts:f{}", i - 1),
                &format!("ts:f{i}"),
                "chain.ts",
                (i - 1) * 10 + 2,
                0,
            );
        }
    }
    let report = analyze_loop_depth(&b.build());
    assert_eq!(report.methods.len(), 400);
    assert!(report.nested_loop_hotspots.is_empty());
    assert!(
        report
            .methods
            .iter()
            .all(|m| m.local_loop_depth == 0 && m.transitive_loop_depth == 0)
    );
}

#[test]
fn cyclic_scc_propagates_zero_depth_entry_and_avoids_bfs_shortcut_lock_in() {
    let mut b = GraphBuilder::new("go", "ready");
    b.add_method("go:entry", "cyc.go", 1, 0);
    b.add_method("go:a", "cyc.go", 10, 1);
    b.add_method("go:b", "cyc.go", 20, 0);
    b.add_call("go:entry", "go:a", "cyc.go", 2, 0);
    b.add_call("go:a", "go:b", "cyc.go", 12, 0);
    b.add_call("go:b", "go:a", "cyc.go", 22, 1);

    b.add_method("go:sa", "short.go", 1, 1);
    b.add_method("go:sb", "short.go", 10, 0);
    b.add_method("go:sc", "short.go", 20, 0);
    b.add_call("go:sc", "go:sa", "short.go", 21, 0);
    b.add_call("go:sb", "go:sa", "short.go", 12, 1);
    b.add_call("go:sc", "go:sb", "short.go", 22, 0);
    b.add_call("go:sa", "go:sc", "short.go", 3, 0);

    let report = analyze_loop_depth(&b.build());
    let by_id = |id: &str| report.methods.iter().find(|m| m.method_id == id).unwrap();

    assert_eq!(by_id("go:a").transitive_loop_depth, 2);
    assert!(!by_id("go:a").call_chain.is_empty());
    assert_eq!(by_id("go:b").transitive_loop_depth, 2);
    let entry = by_id("go:entry");
    assert_eq!(entry.transitive_loop_depth, 2);
    assert_eq!(entry.call_chain.len(), 3);
    assert!(
        report
            .nested_loop_hotspots
            .iter()
            .any(|m| m.method_id == "go:entry")
    );

    for id in ["go:sa", "go:sb", "go:sc"] {
        let m = by_id(id);
        assert!(m.in_recursive_loop_cycle, "{id} must be cyclic");
        assert_eq!(m.transitive_loop_depth, 2, "{id} shortcut lock-in: {m:?}");
    }
    assert_eq!(by_id("go:sc").call_chain[0].to_method, "go:sb");
}
